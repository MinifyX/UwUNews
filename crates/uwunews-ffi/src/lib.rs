//! The engine the UwUNews app talks to: the sign-in at a UwUMail server, News over JMAP
//! (`urn:uwumail:jmap:news`) and a local copy of it in SQLite, in the shapes the screens use.
//!
//! The server fetches the feeds, keeps read and starred, and sends the notifications; this app
//! only shows them and passes on what the person changes. Every call blocks (SQLite, HTTP); the
//! app calls from a background thread. Times cross as unix milliseconds.

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

mod cache;
mod jmap;
mod login;

use cache::{Cache, CollectionRow, ItemFilter, ItemRow, SourceRow};
use jmap::Session;

uniffi::setup_scaffolding!();

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// The most ids one JMAP call takes or gives (the server's `MAX_OBJECTS_IN_GET`).
const PAGE: usize = 500;
const ACCOUNT_KEY: &str = "uwumail-account";
const ITEM_STATE: &str = "item-state";
const ITEM_PROPERTIES: &[&str] = &[
    "sourceId",
    "emailId",
    "title",
    "link",
    "author",
    "publishedAt",
    "receivedAt",
    "summary",
    "imageUrl",
    "isRead",
    "isStarred",
];

// ── What crosses ────────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum NewsError {
    #[error("{message}")]
    Network { message: String },
    #[error("{message}")]
    NotAFeed { message: String },
    #[error("{message}")]
    Invalid { message: String },
    #[error("{message}")]
    Storage { message: String },
    #[error("{message}")]
    Server { message: String },
    #[error("{message}")]
    SignIn { message: String },
    /// The server no longer takes the app password, or nobody is signed in.
    #[error("{message}")]
    SignedOut { message: String },
    #[error("News ist auf diesem Server nicht eingeschaltet.")]
    NotEnabled,
    #[error("Abgebrochen.")]
    Cancelled,
}

type Result<T, E = NewsError> = std::result::Result<T, E>;

fn invalid(message: impl Into<String>) -> NewsError {
    NewsError::Invalid {
        message: message.into(),
    }
}

impl From<rusqlite::Error> for NewsError {
    fn from(error: rusqlite::Error) -> Self {
        NewsError::Storage {
            message: error.to_string(),
        }
    }
}

/// Where the app password lives: the Keychain on iOS.
#[uniffi::export(with_foreign)]
pub trait SecretStore: Send + Sync {
    fn get(&self, name: String) -> Option<Vec<u8>>;
    fn set(&self, name: String, value: Vec<u8>);
    fn delete(&self, name: String);
}

/// Who is signed in where. The password is the app password, for the picture proxy.
#[derive(Debug, Clone, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct Account {
    /// `https://host[:port]`.
    pub server: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Status {
    SignedOut,
    /// Signed in, but the admin has News switched off.
    NotEnabled,
    Ready,
}

/// Where the browser goes for the sign-in, and the scheme it comes back on.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SignIn {
    pub url: String,
    pub callback_scheme: String,
}

/// Which articles a list shows.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Scope {
    All,
    /// The last 24 hours.
    Today,
    Starred,
    Source {
        id: String,
    },
    Collection {
        id: String,
    },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ArticleQuery {
    pub scope: Scope,
    pub unread_only: bool,
    pub search: Option<String>,
    pub limit: u32,
    /// Only after this article in the order: its `sort_at` and key.
    pub before: Option<i64>,
    pub before_key: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Article {
    /// The server's item id.
    pub key: String,
    pub source_id: String,
    pub source_title: String,
    pub title: String,
    pub summary: String,
    pub link: Option<String>,
    pub author: Option<String>,
    pub image_url: Option<String>,
    pub published_at: Option<i64>,
    /// What lists sort by: the publication time, or when the server first saw it.
    pub sort_at: i64,
    pub read: bool,
    pub starred: bool,
    /// A newsletter: the mail it came as. UwUNews shows its summary only.
    pub is_newsletter: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ArticleDetail {
    pub article: Article,
    /// Cleaned by the server; pictures go through its proxy (absolute addresses).
    pub content_html: String,
    pub site_url: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FeedSource {
    pub id: String,
    pub title: String,
    /// Empty for a newsletter source.
    pub url: String,
    pub site_url: Option<String>,
    pub icon_url: Option<String>,
    pub folder: Option<String>,
    pub is_newsletter: bool,
    pub notify: bool,
    pub unread: u32,
    pub last_fetched_at: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FeedCollection {
    /// Empty for one not saved yet.
    pub id: String,
    pub name: String,
    pub symbol: String,
    pub color: String,
    pub all_sources: bool,
    pub source_ids: Vec<String>,
    pub any: Vec<String>,
    pub all: Vec<String>,
    pub exclude: Vec<String>,
    pub search_content: bool,
    pub notify: bool,
    pub unread: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Counts {
    pub unread: u32,
    pub starred: u32,
    pub today: u32,
}

/// A feed found at an address.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FeedPreview {
    pub url: String,
    pub title: String,
    pub site_url: Option<String>,
}

// ── The engine ──────────────────────────────────────────────────────────────

#[derive(uniffi::Object)]
pub struct Engine {
    cache: Mutex<Cache>,
    http: reqwest::blocking::Client,
    secrets: Arc<dyn SecretStore>,
    device: String,
    pending: Mutex<Option<login::Pending>>,
    session: Mutex<Option<Session>>,
    /// One refresh at a time.
    refreshing: Mutex<()>,
}

#[uniffi::export]
impl Engine {
    /// Opens (or makes) the cache in `data_dir`. `device_name` names the app password.
    #[uniffi::constructor]
    pub fn new(
        data_dir: String,
        device_name: String,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Arc<Self>> {
        let dir = Path::new(&data_dir);
        std::fs::create_dir_all(dir).map_err(|e| NewsError::Storage {
            message: e.to_string(),
        })?;
        // What the app kept before it read from UwUMail: nothing of it is used any more.
        for old in ["uwunews.sqlite", "uwunews.sqlite-wal", "uwunews.sqlite-shm"] {
            let _ = std::fs::remove_file(dir.join(old));
        }
        Ok(Arc::new(Self {
            cache: Mutex::new(Cache::open(&dir.join("cache.sqlite"))?),
            http: jmap::http()?,
            secrets,
            device: device_name,
            pending: Mutex::new(None),
            session: Mutex::new(None),
            refreshing: Mutex::new(()),
        }))
    }

    // ── Signing in ──────────────────────────────────────────────────────────

    pub fn account(&self) -> Option<Account> {
        let raw = self.secrets.get(ACCOUNT_KEY.into())?;
        serde_json::from_slice(&raw).ok()
    }

    /// Looks the server up and registers the app; open `url` in a browser sheet that ends on
    /// `callback_scheme`, then hand its address to `finish_sign_in`. `server` may be left empty:
    /// then the domain of `address` is asked.
    pub fn begin_sign_in(&self, server: String, address: String) -> Result<SignIn> {
        let server = match server.trim() {
            "" => address
                .rsplit_once('@')
                .map(|(_, domain)| domain.to_string())
                .ok_or_else(|| invalid("Gib deine Adresse oder den Server an."))?,
            given => given.to_string(),
        };
        let origin = login::origin_of(&server)?;
        let (pending, url) = login::begin(&self.http, &origin, address.trim(), &self.device)?;
        *self.pending.lock() = Some(pending);
        Ok(SignIn {
            url,
            callback_scheme: login::CALLBACK_SCHEME.into(),
        })
    }

    /// Takes the browser's answer, makes the app password and loads News.
    pub fn finish_sign_in(&self, callback_url: String) -> Result<Status> {
        let pending = self
            .pending
            .lock()
            .take()
            .ok_or_else(|| invalid("Keine Anmeldung offen."))?;
        let code = login::code_of(&pending, &callback_url)?;
        let (username, password) = login::finish(&self.http, &pending, &code, &self.device)?;
        self.connect(pending.endpoints.issuer, username, password)
    }

    /// Forgets the account and the copy of its News. The app password stays valid until the
    /// person revokes it in the portal.
    pub fn sign_out(&self) -> Result<()> {
        self.secrets.delete(ACCOUNT_KEY.into());
        *self.session.lock() = None;
        self.cache.lock().clear()?;
        Ok(())
    }

    // ── Loading ─────────────────────────────────────────────────────────────

    /// Fetches the session, the sources and collections, and the items changed since last time.
    pub fn refresh(&self) -> Result<Status> {
        let _one = self.refreshing.lock();
        let Some(account) = self.account() else {
            return Ok(Status::SignedOut);
        };
        let client = self.client(&account);
        let session = match client.session(&session_url(&account.server)) {
            Ok(session) => session,
            Err(NewsError::SignedOut { .. }) => {
                self.sign_out()?;
                return Ok(Status::SignedOut);
            }
            Err(e) => return Err(e),
        };
        *self.session.lock() = Some(session.clone());
        let Some(acc) = session.account_id.clone() else {
            return Ok(Status::NotEnabled);
        };
        self.load_lists(&client, &session, &acc)?;
        self.load_items(&client, &session, &acc)?;
        self.load_memberships(&client, &session, &acc)?;
        Ok(Status::Ready)
    }

    // ── Reading (from the copy) ─────────────────────────────────────────────

    pub fn sources(&self) -> Result<Vec<FeedSource>> {
        let cache = self.cache.lock();
        let unread = cache.unread_by_source()?;
        Ok(cache
            .sources()?
            .into_iter()
            .map(|s| FeedSource {
                unread: unread.get(&s.id).copied().unwrap_or(0),
                is_newsletter: s.kind == "mail",
                url: s.url.unwrap_or_default(),
                id: s.id,
                title: s.title,
                site_url: s.site_url,
                icon_url: s.icon_url,
                folder: s.folder,
                notify: s.notify,
                last_fetched_at: s.last_fetch_at,
                last_error: s.last_error,
            })
            .collect())
    }

    pub fn collections(&self) -> Result<Vec<FeedCollection>> {
        let cache = self.cache.lock();
        let unread = cache.unread_by_collection()?;
        Ok(cache
            .collections()?
            .into_iter()
            .map(|c| FeedCollection {
                unread: unread.get(&c.id).copied().unwrap_or(0),
                all_sources: c.source_ids.is_none(),
                source_ids: c.source_ids.unwrap_or_default(),
                id: c.id,
                name: c.name,
                symbol: c.symbol,
                color: c.color,
                any: c.any,
                all: c.all,
                exclude: c.exclude,
                search_content: c.search_content,
                notify: c.notify,
            })
            .collect())
    }

    pub fn counts(&self) -> Result<Counts> {
        let cache = self.cache.lock();
        let unread = ItemFilter {
            unread_only: true,
            ..ItemFilter::default()
        };
        Ok(Counts {
            unread: cache.count(&unread)?,
            starred: cache.count(&ItemFilter {
                starred: true,
                ..ItemFilter::default()
            })?,
            today: cache.count(&ItemFilter {
                since: Some(now_ms() - DAY_MS),
                ..unread
            })?,
        })
    }

    pub fn articles(&self, query: ArticleQuery) -> Result<Vec<Article>> {
        let mut filter = scope_filter(&query.scope);
        filter.unread_only = query.unread_only;
        filter.search = query.search;
        filter.limit = query.limit;
        filter.before = query.before.zip(query.before_key);
        let cache = self.cache.lock();
        let titles = source_titles(&cache)?;
        Ok(cache
            .items(&filter)?
            .into_iter()
            .map(|row| article_out(row, &titles))
            .collect())
    }

    /// The article with its text: from the copy, else from the server (and kept).
    pub fn article(&self, key: String) -> Result<Option<ArticleDetail>> {
        let Some((row, content)) = self.cache.lock().item(&key)? else {
            return Ok(None);
        };
        let content = match content {
            Some(html) => html,
            None => {
                let html = self.fetch_content(&key).unwrap_or_default();
                if !html.is_empty() {
                    self.cache.lock().set_content(&key, &html)?;
                }
                html
            }
        };
        let cache = self.cache.lock();
        let site_url = cache
            .sources()?
            .into_iter()
            .find(|s| s.id == row.source_id)
            .and_then(|s| s.site_url);
        let titles = source_titles(&cache)?;
        Ok(Some(ArticleDetail {
            article: article_out(row, &titles),
            content_html: content,
            site_url,
        }))
    }

    // ── Read and starred ────────────────────────────────────────────────────

    pub fn set_read(&self, keys: Vec<String>, read: bool) -> Result<()> {
        for chunk in keys.chunks(PAGE) {
            let update: serde_json::Map<String, Value> = chunk
                .iter()
                .map(|k| (k.clone(), json!({ "isRead": read })))
                .collect();
            self.call_one("NewsItem/set", json!({ "update": update }))?;
            self.cache.lock().set_read(chunk, read)?;
        }
        Ok(())
    }

    pub fn set_starred(&self, key: String, starred: bool) -> Result<()> {
        let update = json!({ key.clone(): { "isStarred": starred } });
        let answer = self.call_one("NewsItem/set", json!({ "update": update }))?;
        if let Some(error) = jmap::set_error(&answer, "notUpdated", &key) {
            return Err(error);
        }
        self.cache.lock().set_starred(&key, starred)?;
        Ok(())
    }

    /// Marks what the scope lists as read; returns the ids it changed, to undo.
    pub fn mark_all_read(&self, scope: Scope) -> Result<Vec<String>> {
        let args = match &scope {
            Scope::All => json!({}),
            Scope::Source { id } => json!({ "sourceId": id }),
            Scope::Collection { id } => json!({ "collectionId": id }),
            Scope::Today | Scope::Starred => {
                let filter = ItemFilter {
                    unread_only: true,
                    ..scope_filter(&scope)
                };
                let ids = self.cache.lock().item_ids(&filter)?;
                self.set_read(ids.clone(), true)?;
                return Ok(ids);
            }
        };
        let answer = self.call_one("NewsItem/markAllRead", args)?;
        let ids = strings(answer.get("markedIds"));
        self.cache.lock().set_read(&ids, true)?;
        Ok(ids)
    }

    // ── Sources ─────────────────────────────────────────────────────────────

    /// The feeds behind an address (a feed, a page, a bare host), without subscribing.
    pub fn preview(&self, input: String) -> Result<Vec<FeedPreview>> {
        let answer = self.call_one("NewsSource/discover", json!({ "url": input.trim() }))?;
        let feeds = answer
            .get("feeds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let found: Vec<FeedPreview> = feeds
            .iter()
            .filter_map(|f| {
                let url = f.get("url")?.as_str()?.to_string();
                Some(FeedPreview {
                    title: text(f, "title").unwrap_or_else(|| url.clone()),
                    site_url: text(f, "siteUrl"),
                    url,
                })
            })
            .collect();
        if found.is_empty() {
            return Err(NewsError::NotAFeed {
                message: String::new(),
            });
        }
        Ok(found)
    }

    /// Subscribes to the feed at `url` and puts it into the given collections. Its items come
    /// with the server's next round, within a minute.
    pub fn add_source(
        &self,
        url: String,
        notify: bool,
        collection_ids: Vec<String>,
    ) -> Result<FeedSource> {
        let position = self.cache.lock().sources()?.len();
        let answer = self.call_one(
            "NewsSource/set",
            json!({ "create": { "n": { "url": url.trim(), "notify": notify, "position": position } } }),
        )?;
        if let Some(error) = jmap::set_error(&answer, "notCreated", "n") {
            return Err(error);
        }
        let id = answer
            .pointer("/created/n/id")
            .and_then(Value::as_str)
            .ok_or_else(|| jmap::server("Der Server hat die Quelle nicht angelegt."))?
            .to_string();
        let collections = self.cache.lock().collections()?;
        let update: serde_json::Map<String, Value> = collections
            .into_iter()
            .filter(|c| collection_ids.contains(&c.id))
            .filter_map(|c| {
                let mut ids = c.source_ids?;
                ids.push(id.clone());
                Some((c.id, json!({ "sourceIds": ids })))
            })
            .collect();
        if !update.is_empty() {
            self.call_one("NewsCollection/set", json!({ "update": update }))?;
        }
        let _ = self.refresh();
        self.sources()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| jmap::server("Die neue Quelle fehlt in der Liste."))
    }

    pub fn update_source(&self, id: String, title: String, notify: bool) -> Result<()> {
        let title = Some(title.trim().to_string()).filter(|t| !t.is_empty());
        let answer = self.call_one(
            "NewsSource/set",
            json!({ "update": { id.clone(): { "title": title, "notify": notify } } }),
        )?;
        self.after_set(&answer, "notUpdated", &id)
    }

    pub fn delete_source(&self, id: String) -> Result<()> {
        let answer = self.call_one("NewsSource/set", json!({ "destroy": [id.clone()] }))?;
        self.after_set(&answer, "notDestroyed", &id)
    }

    // ── Collections ─────────────────────────────────────────────────────────

    pub fn save_collection(&self, collection: FeedCollection) -> Result<FeedCollection> {
        let name = collection.name.trim();
        if name.is_empty() {
            return Err(invalid("Die Sammlung braucht einen Namen."));
        }
        let mut object = json!({
            "name": name,
            "symbol": collection.symbol,
            "color": collection.color,
            "sourceIds": if collection.all_sources { Value::Null } else { json!(collection.source_ids) },
            "rules": {
                "any": collection.any,
                "all": collection.all,
                "exclude": collection.exclude,
                "searchIn": if collection.search_content { "titleAndContent" } else { "title" },
            },
            "notify": collection.notify,
        });
        let (args, field, key) = if collection.id.is_empty() {
            object["position"] = json!(self.cache.lock().collections()?.len());
            (
                json!({ "create": { "n": object } }),
                "notCreated",
                "n".to_string(),
            )
        } else {
            let id = collection.id.clone();
            (
                json!({ "update": { id.clone(): object } }),
                "notUpdated",
                id,
            )
        };
        let answer = self.call_one("NewsCollection/set", args)?;
        if let Some(error) = jmap::set_error(&answer, field, &key) {
            return Err(error);
        }
        let id = answer
            .pointer("/created/n/id")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or(collection.id);
        let _ = self.refresh();
        self.collections()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| jmap::server("Die Sammlung fehlt in der Liste."))
    }

    pub fn delete_collection(&self, id: String) -> Result<()> {
        let answer = self.call_one("NewsCollection/set", json!({ "destroy": [id.clone()] }))?;
        self.after_set(&answer, "notDestroyed", &id)
    }

    pub fn order_collections(&self, ids: Vec<String>) -> Result<()> {
        let update: serde_json::Map<String, Value> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), json!({ "position": i })))
            .collect();
        self.call_one("NewsCollection/set", json!({ "update": update }))?;
        self.refresh().map(|_| ())
    }

    // ── OPML ────────────────────────────────────────────────────────────────

    /// Subscribes to every feed of the file; returns how many are new.
    pub fn import_opml(&self, data: Vec<u8>) -> Result<u32> {
        let (client, session, acc) = self.ready()?;
        let blob = client.upload(&session, &acc, data)?;
        let answer = self.call_one("NewsOpml/import", json!({ "blobId": blob }))?;
        let _ = self.refresh();
        Ok(answer
            .get("created")
            .and_then(Value::as_array)
            .map_or(0, |c| c.len() as u32))
    }

    pub fn export_opml(&self) -> Result<String> {
        let answer = self.call_one("NewsOpml/export", json!({}))?;
        let blob = text(&answer, "blobId").ok_or_else(|| jmap::server("Kein Export erhalten."))?;
        let (client, session, acc) = self.ready()?;
        String::from_utf8(client.download(&session, &acc, &blob)?)
            .map_err(|_| jmap::server("Der Export ist kein Text."))
    }
}

impl Engine {
    /// Signs in with an app password made elsewhere: what `finish_sign_in` ends with, and what
    /// the tests use (with a plain-http session).
    pub fn connect(&self, server: String, username: String, password: String) -> Result<Status> {
        let account = Account {
            server: server.trim_end_matches('/').to_string(),
            username,
            password,
        };
        // Only an account that works is kept.
        self.client(&account)
            .session(&session_url(&account.server))?;
        self.cache.lock().clear()?;
        let raw = serde_json::to_vec(&account).map_err(|e| invalid(e.to_string()))?;
        self.secrets.set(ACCOUNT_KEY.into(), raw);
        self.refresh()
    }

    fn client(&self, account: &Account) -> jmap::Client {
        jmap::Client {
            http: self.http.clone(),
            username: account.username.clone(),
            password: account.password.clone(),
        }
    }

    /// The client, the session and the News account, fetching the session when needed.
    fn ready(&self) -> Result<(jmap::Client, Session, String)> {
        let account = self.account().ok_or(NewsError::SignedOut {
            message: "Nicht angemeldet.".into(),
        })?;
        let client = self.client(&account);
        let known = self.session.lock().clone();
        let session = match known {
            Some(session) => session,
            None => {
                let session = client.session(&session_url(&account.server))?;
                *self.session.lock() = Some(session.clone());
                session
            }
        };
        let acc = session.account_id.clone().ok_or(NewsError::NotEnabled)?;
        Ok((client, session, acc))
    }

    /// One News method for the account; the answer's arguments.
    fn call_one(&self, method: &str, mut args: Value) -> Result<Value> {
        let (client, session, acc) = self.ready()?;
        args["accountId"] = json!(acc);
        let mut answers = client.call(&session, vec![json!([method, args, "0"])])?;
        answers
            .pop()
            .ok_or_else(|| jmap::server("Der Server hat nicht geantwortet."))
    }

    fn after_set(&self, answer: &Value, field: &str, id: &str) -> Result<()> {
        if let Some(error) = jmap::set_error(answer, field, id) {
            return Err(error);
        }
        self.refresh().map(|_| ())
    }

    fn fetch_content(&self, id: &str) -> Result<String> {
        let answer = self.call_one(
            "NewsItem/get",
            json!({ "ids": [id], "properties": ["contentHtml", "fullTextHtml"] }),
        )?;
        let item = answer.pointer("/list/0").cloned().unwrap_or(Value::Null);
        let html = text(&item, "fullTextHtml")
            .filter(|h| !h.trim().is_empty())
            .or_else(|| text(&item, "contentHtml"))
            .unwrap_or_default();
        let server = self.account().map(|a| a.server).unwrap_or_default();
        // Pictures come through the server's proxy, named relative to it.
        Ok(html.replace("src=\"/jmap/", &format!("src=\"{server}/jmap/")))
    }

    fn load_lists(&self, client: &jmap::Client, session: &Session, acc: &str) -> Result<()> {
        let answers = client.call(
            session,
            vec![
                json!(["NewsSource/get", { "accountId": acc, "ids": null }, "s"]),
                json!(["NewsCollection/get", { "accountId": acc, "ids": null }, "c"]),
            ],
        )?;
        let list = |i: usize| {
            answers
                .get(i)
                .and_then(|a| a.get("list"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let base = session_url(&self.account().map(|a| a.server).unwrap_or_default());
        let sources: Vec<SourceRow> = list(0).iter().map(|s| source_row(s, &base)).collect();
        let collections: Vec<CollectionRow> = list(1).iter().map(collection_row).collect();
        let mut cache = self.cache.lock();
        cache.replace_sources(&sources)?;
        cache.replace_collections(&collections)?;
        Ok(())
    }

    fn load_items(&self, client: &jmap::Client, session: &Session, acc: &str) -> Result<()> {
        let since = self.cache.lock().meta(ITEM_STATE)?;
        if let Some(since) = since {
            match self.item_changes(client, session, acc, since) {
                Ok(()) => return Ok(()),
                Err(e @ (NewsError::Network { .. } | NewsError::SignedOut { .. })) => {
                    return Err(e)
                }
                // Too old to say what changed (or anything else odd): load all again.
                Err(_) => {}
            }
        }
        let base = session_url(&self.account().map(|a| a.server).unwrap_or_default());
        let mut all = Vec::new();
        let mut state = None;
        loop {
            let answers = client.call(
                session,
                vec![
                    json!(["NewsItem/query", { "accountId": acc, "position": all.len(), "limit": PAGE }, "q"]),
                    json!(["NewsItem/get", { "accountId": acc, "properties": ITEM_PROPERTIES,
                        "#ids": { "resultOf": "q", "name": "NewsItem/query", "path": "/ids" } }, "g"]),
                ],
            )?;
            let ids = strings(answers[0].get("ids"));
            state = state.or_else(|| text(&answers[1], "state"));
            let rows = item_rows(&answers[1], &base);
            self.cache.lock().put_items(&rows)?;
            let done = ids.len() < PAGE;
            all.extend(ids);
            if done {
                break;
            }
        }
        let mut cache = self.cache.lock();
        cache.keep_items(&all)?;
        cache.set_meta(ITEM_STATE, state.as_deref())?;
        Ok(())
    }

    fn item_changes(
        &self,
        client: &jmap::Client,
        session: &Session,
        acc: &str,
        mut since: String,
    ) -> Result<()> {
        let base = session_url(&self.account().map(|a| a.server).unwrap_or_default());
        loop {
            let answers = client.call(
                session,
                vec![json!(["NewsItem/changes", { "accountId": acc, "sinceState": since, "maxChanges": PAGE }, "c"])],
            )?;
            let changes = &answers[0];
            let mut changed = strings(changes.get("created"));
            changed.extend(strings(changes.get("updated")));
            for chunk in changed.chunks(PAGE) {
                let got = client.call(
                    session,
                    vec![json!(["NewsItem/get", { "accountId": acc, "ids": chunk, "properties": ITEM_PROPERTIES }, "g"])],
                )?;
                self.cache.lock().put_items(&item_rows(&got[0], &base))?;
            }
            let mut cache = self.cache.lock();
            cache.remove_items(&strings(changes.get("destroyed")))?;
            since = text(changes, "newState").ok_or_else(|| jmap::server("Kein neuer Stand."))?;
            cache.set_meta(ITEM_STATE, Some(&since))?;
            if !changes
                .get("hasMoreChanges")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Ok(());
            }
        }
    }

    /// Which items each collection holds: the server works the rules out.
    fn load_memberships(&self, client: &jmap::Client, session: &Session, acc: &str) -> Result<()> {
        let ids: Vec<String> = self
            .cache
            .lock()
            .collections()?
            .into_iter()
            .map(|c| c.id)
            .collect();
        for id in ids {
            let mut members = Vec::new();
            loop {
                let answers = client.call(
                    session,
                    vec![json!(["NewsItem/query", { "accountId": acc,
                        "filter": { "collectionId": id }, "position": members.len(), "limit": PAGE }, "q"])],
                )?;
                let page = strings(answers[0].get("ids"));
                let done = page.len() < PAGE;
                members.extend(page);
                if done {
                    break;
                }
            }
            self.cache.lock().set_collection_items(&id, &members)?;
        }
        Ok(())
    }
}

// ── Plumbing ────────────────────────────────────────────────────────────────

fn session_url(server: &str) -> String {
    format!("{server}/jmap/session")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(String::from)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// A JMAP UTCDate (`2026-12-11T15:48:31Z`, fractions allowed) as unix milliseconds.
pub fn parse_date(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || !text.ends_with('Z') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, min, s) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || min > 59 || s > 60 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + min) * 60_000 + s * 1000)
}

fn scope_filter(scope: &Scope) -> ItemFilter {
    let mut filter = ItemFilter::default();
    match scope {
        Scope::All => {}
        Scope::Today => filter.since = Some(now_ms() - DAY_MS),
        Scope::Starred => filter.starred = true,
        Scope::Source { id } => filter.source_id = Some(id.clone()),
        Scope::Collection { id } => filter.collection_id = Some(id.clone()),
    }
    filter
}

fn source_titles(cache: &Cache) -> Result<std::collections::HashMap<String, String>> {
    Ok(cache
        .sources()?
        .into_iter()
        .map(|s| (s.id, s.title))
        .collect())
}

fn article_out(row: ItemRow, titles: &std::collections::HashMap<String, String>) -> Article {
    Article {
        source_title: titles.get(&row.source_id).cloned().unwrap_or_default(),
        is_newsletter: row.email_id.is_some(),
        key: row.id,
        source_id: row.source_id,
        title: row.title,
        summary: row.summary,
        link: row.link,
        author: row.author,
        image_url: row.image_url,
        published_at: row.published_at,
        sort_at: row.sort_at,
        read: row.read,
        starred: row.starred,
    }
}

fn source_row(s: &Value, base: &str) -> SourceRow {
    let matcher = s.pointer("/matcher/value").and_then(Value::as_str);
    let title = text(s, "title")
        .filter(|t| !t.trim().is_empty())
        .or_else(|| text(s, "feedTitle"))
        .or_else(|| text(s, "url"))
        .or_else(|| matcher.map(String::from))
        .unwrap_or_default();
    SourceRow {
        id: text(s, "id").unwrap_or_default(),
        kind: text(s, "kind").unwrap_or_else(|| "feed".into()),
        url: text(s, "url"),
        title,
        site_url: text(s, "siteUrl"),
        icon_url: text(s, "iconUrl").map(|u| jmap::absolute(base, &u)),
        notify: s.get("notify").and_then(Value::as_bool).unwrap_or(false),
        position: s.get("position").and_then(Value::as_i64).unwrap_or(0),
        folder: text(s, "folder"),
        last_fetch_at: s
            .get("lastFetchAt")
            .and_then(Value::as_str)
            .and_then(parse_date),
        last_error: text(s, "lastError"),
    }
}

fn collection_row(c: &Value) -> CollectionRow {
    let rules = c.get("rules").cloned().unwrap_or(Value::Null);
    CollectionRow {
        id: text(c, "id").unwrap_or_default(),
        name: text(c, "name").unwrap_or_default(),
        symbol: text(c, "symbol").unwrap_or_default(),
        color: text(c, "color").unwrap_or_default(),
        source_ids: c
            .get("sourceIds")
            .filter(|v| !v.is_null())
            .map(|v| strings(Some(v))),
        any: strings(rules.get("any")),
        all: strings(rules.get("all")),
        exclude: strings(rules.get("exclude")),
        search_content: rules.get("searchIn").and_then(Value::as_str) == Some("titleAndContent"),
        notify: c.get("notify").and_then(Value::as_bool).unwrap_or(false),
        position: c.get("position").and_then(Value::as_i64).unwrap_or(0),
    }
}

fn item_rows(answer: &Value, base: &str) -> Vec<ItemRow> {
    let Some(list) = answer.get("list").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|i| {
            let published_at = i
                .get("publishedAt")
                .and_then(Value::as_str)
                .and_then(parse_date);
            let received_at = i
                .get("receivedAt")
                .and_then(Value::as_str)
                .and_then(parse_date);
            let flag = |k: &str| i.get(k).and_then(Value::as_bool).unwrap_or(false);
            Some(ItemRow {
                id: text(i, "id")?,
                source_id: text(i, "sourceId")?,
                email_id: text(i, "emailId"),
                title: text(i, "title").unwrap_or_default(),
                summary: text(i, "summary").unwrap_or_default(),
                link: text(i, "link"),
                author: text(i, "author"),
                image_url: text(i, "imageUrl").map(|u| jmap::absolute(base, &u)),
                published_at,
                sort_at: published_at.or(received_at).unwrap_or(0),
                read: flag("isRead"),
                starred: flag("isStarred"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(parse_date("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_date("2026-12-11T15:48:31Z"), Some(1_797_004_111_000));
        assert_eq!(
            parse_date("2024-02-29T00:00:00.123Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(parse_date("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_date("gestern"), None);
    }
}
