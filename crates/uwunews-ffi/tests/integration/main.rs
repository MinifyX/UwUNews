//! The engine against a small fake UwUMail server on 127.0.0.1: just enough JMAP
//! (`urn:uwumail:jmap:news`) to load, change and mark items.

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use uwunews_ffi::*;

#[derive(Default)]
struct Secrets(Mutex<HashMap<String, Vec<u8>>>);

impl SecretStore for Secrets {
    fn get(&self, name: String) -> Option<Vec<u8>> {
        self.0.lock().get(&name).cloned()
    }
    fn set(&self, name: String, value: Vec<u8>) {
        self.0.lock().insert(name, value);
    }
    fn delete(&self, name: String) {
        self.0.lock().remove(&name);
    }
}

#[derive(Default)]
struct World {
    enabled: bool,
    /// id → item JSON.
    items: Vec<Value>,
    /// Changes in order: (state after, id, destroyed).
    log: Vec<(u64, String, bool)>,
    state: u64,
    calls: Vec<String>,
    collection_members: Vec<String>,
}

impl World {
    fn touch(&mut self, id: &str, destroyed: bool) {
        self.state += 1;
        self.log.push((self.state, id.into(), destroyed));
    }

    fn add_item(&mut self, id: &str, title: &str, date: &str) {
        self.items.push(json!({
            "id": id, "sourceId": "ns1", "emailId": null, "title": title, "link": null,
            "author": null, "publishedAt": date, "receivedAt": date, "summary": format!("Über {title}"),
            "imageUrl": "/jmap/image/a1?url=https%3A%2F%2Fcats.example.com%2Fa.png",
            "isRead": false, "isStarred": false,
            "contentHtml": "<p>Text <img src=\"/jmap/image/a1?url=x\"></p>", "fullTextHtml": null,
        }));
        self.touch(id, false);
    }

    fn answer(&mut self, name: &str, args: &Value, earlier: &[(String, Value)]) -> (String, Value) {
        self.calls.push(name.to_string());
        if !self.enabled {
            return (
                "error".into(),
                json!({ "type": "accountNotSupportedByMethod" }),
            );
        }
        let state = self.state.to_string();
        let answer = match name {
            "NewsSource/get" => json!({ "accountId": "a1", "state": state, "list": [{
                "id": "ns1", "kind": "feed", "url": "https://cats.example.com/rss.xml", "title": null,
                "feedTitle": "Katzen", "siteUrl": "https://cats.example.com/", "iconUrl": null,
                "notify": true, "position": 0, "folder": "Tiere", "lastFetchAt": "2026-12-11T10:00:00Z",
                "lastError": null, "failures": 0 }] }),
            "NewsCollection/get" => json!({ "accountId": "a1", "state": state, "list": [{
                "id": "nc1", "name": "Wichtig", "symbol": "star", "color": "pink", "sourceIds": null,
                "rules": { "any": ["wichtig"], "all": [], "exclude": [], "searchIn": "title" },
                "notify": false, "position": 0 }] }),
            "NewsItem/query" => {
                let ids: Vec<String> = if args.pointer("/filter/collectionId").is_some() {
                    self.collection_members.clone()
                } else {
                    self.items
                        .iter()
                        .map(|i| i["id"].as_str().unwrap().to_string())
                        .collect()
                };
                let position = args["position"].as_u64().unwrap_or(0) as usize;
                let limit = args["limit"].as_u64().unwrap_or(500) as usize;
                let page: Vec<_> = ids.into_iter().skip(position).take(limit).collect();
                json!({ "accountId": "a1", "ids": page, "position": position })
            }
            "NewsItem/get" => {
                let ids = match args.get("#ids") {
                    Some(r) => {
                        let of = r["resultOf"].as_str().unwrap();
                        earlier.iter().find(|(tag, _)| tag == of).unwrap().1["ids"].clone()
                    }
                    None => args["ids"].clone(),
                };
                let wanted: Vec<&str> = ids
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                let list: Vec<Value> = self
                    .items
                    .iter()
                    .filter(|i| wanted.contains(&i["id"].as_str().unwrap()))
                    .cloned()
                    .collect();
                json!({ "accountId": "a1", "state": state, "list": list })
            }
            "NewsItem/changes" => {
                let since: u64 = args["sinceState"].as_str().unwrap().parse().unwrap();
                let mut created = Vec::new();
                let mut destroyed = Vec::new();
                for (at, id, gone) in &self.log {
                    if *at > since {
                        if *gone {
                            destroyed.push(id.clone())
                        } else {
                            created.push(id.clone())
                        }
                    }
                }
                json!({ "accountId": "a1", "oldState": since.to_string(), "newState": state,
                        "hasMoreChanges": false, "created": [], "updated": created, "destroyed": destroyed })
            }
            "NewsItem/set" => {
                let mut updated = serde_json::Map::new();
                for (id, patch) in args["update"].as_object().unwrap() {
                    if let Some(item) = self.items.iter_mut().find(|i| i["id"] == id.as_str()) {
                        for (k, v) in patch.as_object().unwrap() {
                            item[k] = v.clone();
                        }
                        updated.insert(id.clone(), Value::Null);
                    }
                }
                for id in updated.keys() {
                    self.touch(id, false);
                }
                json!({ "accountId": "a1", "newState": self.state.to_string(), "updated": updated })
            }
            "NewsItem/markAllRead" => {
                let mut marked = Vec::new();
                for item in self.items.iter_mut().filter(|i| i["isRead"] == false) {
                    item["isRead"] = json!(true);
                    marked.push(item["id"].as_str().unwrap().to_string());
                }
                for id in &marked {
                    self.touch(id, false);
                }
                json!({ "accountId": "a1", "markedIds": marked })
            }
            _ => return ("error".into(), json!({ "type": "unknownMethod" })),
        };
        (name.into(), answer)
    }
}

struct Server {
    base: String,
    world: Arc<Mutex<World>>,
}

const AUTH: &str = "Basic bWluaUBleGFtcGxlLmNvbTpzZWNyZXQ="; // mini@example.com:secret

impl Server {
    fn start(enabled: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let world = Arc::new(Mutex::new(World {
            enabled,
            ..World::default()
        }));
        let shared = world.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let world = shared.clone();
                std::thread::spawn(move || serve(stream, &world));
            }
        });
        Self { base, world }
    }
}

fn serve(stream: std::net::TcpStream, world: &Mutex<World>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let (mut length, mut auth) = (0usize, String::new());
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => auth = value.trim().to_string(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let (status, answer) = if auth != AUTH {
        ("401 Unauthorized", json!({}))
    } else if path == "/jmap/session" {
        let enabled = world.lock().enabled;
        let mut caps = json!({ "urn:ietf:params:jmap:core": {} });
        let mut primary = json!({});
        if enabled {
            caps["urn:uwumail:jmap:news"] = json!({});
            primary["urn:uwumail:jmap:news"] = json!("a1");
        }
        (
            "200 OK",
            json!({
                "capabilities": caps, "primaryAccounts": primary, "state": "s1",
                "apiUrl": "/jmap/api", "uploadUrl": "/jmap/upload/{accountId}/",
                "downloadUrl": "/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
            }),
        )
    } else if path == "/jmap/api" {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let mut done: Vec<(String, Value)> = Vec::new();
        let mut responses = Vec::new();
        for call in request["methodCalls"].as_array().unwrap() {
            let (name, args, tag) = (
                call[0].as_str().unwrap(),
                &call[1],
                call[2].as_str().unwrap(),
            );
            assert_eq!(args["accountId"], "a1", "{name} without the account");
            let (name, answer) = world.lock().answer(name, args, &done);
            done.push((tag.to_string(), answer.clone()));
            responses.push(json!([name, answer, tag]));
        }
        (
            "200 OK",
            json!({ "methodResponses": responses, "sessionState": "s1" }),
        )
    } else {
        ("404 Not Found", json!({}))
    };
    let body = answer.to_string();
    let mut stream = stream;
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn engine() -> (tempdir::Dir, Arc<Engine>) {
    let dir = tempdir::Dir::new();
    let engine = Engine::new(dir.path(), "Test".into(), Arc::new(Secrets::default())).unwrap();
    (dir, engine)
}

/// A temporary directory without another dependency.
mod tempdir {
    pub struct Dir(std::path::PathBuf);
    impl Dir {
        pub fn new() -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "uwunews-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        pub fn path(&self) -> String {
            self.0.to_string_lossy().into()
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn all(limit: u32) -> ArticleQuery {
    ArticleQuery {
        scope: Scope::All,
        unread_only: false,
        search: None,
        limit,
        before: None,
        before_key: None,
    }
}

#[test]
fn without_news_the_server_says_so() {
    let server = Server::start(false);
    let (_dir, engine) = engine();
    let status = engine
        .connect(
            server.base.clone(),
            "mini@example.com".into(),
            "secret".into(),
        )
        .unwrap();
    assert_eq!(status, Status::NotEnabled);
    assert!(matches!(
        engine.preview("cats.example.com".into()),
        Err(NewsError::NotEnabled)
    ));
}

#[test]
fn a_wrong_password_is_not_kept() {
    let server = Server::start(true);
    let (_dir, engine) = engine();
    let error = engine
        .connect(
            server.base.clone(),
            "mini@example.com".into(),
            "wrong".into(),
        )
        .unwrap_err();
    assert!(matches!(error, NewsError::SignedOut { .. }));
    assert!(engine.account().is_none());
    assert_eq!(engine.refresh().unwrap(), Status::SignedOut);
}

#[test]
fn loads_everything_then_only_changes() {
    let server = Server::start(true);
    {
        let mut world = server.world.lock();
        world.add_item("ni1", "Katze schläft", "2026-12-10T08:00:00Z");
        world.add_item("ni2", "Wichtig: Futter", "2026-12-11T08:00:00Z");
        world.collection_members = vec!["ni2".into()];
    }
    let (_dir, engine) = engine();
    let status = engine
        .connect(
            server.base.clone(),
            "mini@example.com".into(),
            "secret".into(),
        )
        .unwrap();
    assert_eq!(status, Status::Ready);

    let list = engine.articles(all(10)).unwrap();
    assert_eq!(
        list.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(),
        ["ni2", "ni1"]
    );
    assert_eq!(list[0].source_title, "Katzen");
    let image = list[0].image_url.as_deref().unwrap();
    assert!(
        image.starts_with(&format!("{}/jmap/image/a1?", server.base)),
        "{image}"
    );

    let sources = engine.sources().unwrap();
    assert_eq!(sources[0].unread, 2);
    assert_eq!(sources[0].folder.as_deref(), Some("Tiere"));
    let collections = engine.collections().unwrap();
    assert!(collections[0].all_sources);
    assert_eq!(collections[0].unread, 1);
    assert_eq!(collections[0].any, ["wichtig"]);
    let in_collection = engine
        .articles(ArticleQuery {
            scope: Scope::Collection { id: "nc1".into() },
            ..all(10)
        })
        .unwrap();
    assert_eq!(in_collection.len(), 1);

    // The text comes on opening, with pictures through the server.
    let detail = engine.article("ni1".into()).unwrap().unwrap();
    assert!(detail
        .content_html
        .contains(&format!("src=\"{}/jmap/image/a1?url=x\"", server.base)));

    // Read here goes to the server.
    engine.set_read(vec!["ni1".into()], true).unwrap();
    assert_eq!(server.world.lock().items[0]["isRead"], true);
    assert_eq!(engine.counts().unwrap().unread, 1);

    // Changes elsewhere arrive as changes, not as a new full load.
    {
        let mut world = server.world.lock();
        world.items.retain(|i| i["id"] != "ni2");
        world.touch("ni2", true);
        world.add_item("ni3", "Neue Katze", "2026-12-11T09:00:00Z");
        world.calls.clear();
    }
    assert_eq!(engine.refresh().unwrap(), Status::Ready);
    let calls = server.world.lock().calls.clone();
    assert!(calls.contains(&"NewsItem/changes".to_string()), "{calls:?}");
    let keys: Vec<_> = engine
        .articles(all(10))
        .unwrap()
        .into_iter()
        .map(|a| a.key)
        .collect();
    assert_eq!(keys, ["ni3", "ni1"]);

    // Mark all read, with the ids to undo.
    let marked = engine.mark_all_read(Scope::All).unwrap();
    assert_eq!(marked, ["ni3"]);
    assert_eq!(engine.counts().unwrap().unread, 0);

    engine.sign_out().unwrap();
    assert!(engine.account().is_none());
    assert!(engine.articles(all(10)).unwrap().is_empty());
}

#[test]
fn pages_through_long_lists() {
    let server = Server::start(true);
    {
        let mut world = server.world.lock();
        for n in 0..1203 {
            world.add_item(
                &format!("ni{n}"),
                &format!("Artikel {n}"),
                "2026-12-01T00:00:00Z",
            );
        }
    }
    let (_dir, engine) = engine();
    engine
        .connect(
            server.base.clone(),
            "mini@example.com".into(),
            "secret".into(),
        )
        .unwrap();
    assert_eq!(engine.counts().unwrap().unread, 1203);
    let first = engine.articles(all(50)).unwrap();
    let last = first.last().unwrap();
    let next = engine
        .articles(ArticleQuery {
            before: Some(last.sort_at),
            before_key: Some(last.key.clone()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(next.len(), 50);
    assert!(next.iter().all(|a| first.iter().all(|f| f.key != a.key)));
}
