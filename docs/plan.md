# UwUNews — Plan

> Die iOS-App zu **News in UwUMail**: RSS-, Atom- und JSON-Feeds, Sammlungen, Filter-Feeds.
> Der UwUMail-Server holt die Feeds und hält Quellen, Sammlungen, gelesen und gemerkt;
> UwUNews zeigt sie an und gibt Änderungen weiter.

| | |
|---|---|
| **Plattform** | iOS 26 (SwiftUI, Liquid Glass) |
| **Bundle-ID** | `app.uwunews.ios` |
| **Kern** | Rust-Crate `uwunews-ffi`, für iOS per UniFFI als XCFramework (`bindings/swift`) |
| **Server** | UwUMail-Server ab 0.42 mit eingeschaltetem News (`urn:uwumail:jmap:news`, dort `docs/news.md`) |
| **Sprache** | Deutsch + Englisch (String Catalog) |

## Aufbau (`crates/uwunews-ffi`)

| Datei | Inhalt |
|---|---|
| `src/login.rs` | „Mit UwUMail anmelden“ wie im UwUMail-Client: OAuth-Metadaten, Registrierung (RFC 7591), PKCE, Scope `app-password`, dann ein App-Passwort. Redirect `app.uwunews:/oauth` über `ASWebAuthenticationSession` |
| `src/jmap.rs` | Session und Methodenaufrufe mit dem App-Passwort (Basic), Upload/Download für OPML; keine Redirects |
| `src/cache.rs` | SQLite nur als Kopie: Quellen, Sammlungen, Artikel, Zugehörigkeit zu Sammlungen, JMAP-Stand. Andere Version → wird geleert und neu geladen |
| `src/lib.rs` | die `Engine` für Swift |

Das App-Passwort liegt im Schlüsselbund (`SecretStore`), nicht in der SQLite. Abmelden löscht es und
die Kopie; widerrufen wird es im UwUMail-Portal unter *Sicherheit*.

## Laden

- Beim Start, beim Zurückkommen nach 5 Minuten und per Pull-to-refresh: Session holen, ohne
  News-Capability → Hinweis „News ist auf diesem Server nicht eingeschaltet“.
- Quellen und Sammlungen jedes Mal ganz (wenige), Artikel per `NewsItem/changes` seit dem
  gespeicherten Stand, beim ersten Mal (oder wenn der Server den Stand nicht mehr kennt) alle per
  `NewsItem/query` + `NewsItem/get` in 500er-Seiten.
- Welche Artikel in einer Sammlung liegen, rechnet der Server aus (`NewsItem/query` mit
  `collectionId`); Zählungen, Listen und die Suche laufen danach auf der Kopie.
- Der Artikeltext (`fullTextHtml`, sonst `contentHtml`) kommt beim Öffnen und bleibt in der Kopie.
  Bilder laufen über den Bilder-Proxy des Servers; Leser (WKWebView) und Listen (URLSession) melden
  sich dort mit dem App-Passwort an.
- Gelesen, gemerkt, „Alles gelesen“, Quellen, Sammlungen und OPML gehen direkt an den Server.
  Offline lässt sich lesen, aber nichts ändern (keine Warteschlange).

## Mitteilungen

Kommen vom Server (`NewsNotification`), die App ruft keine Feeds mehr selbst ab
(`BGAppRefreshTask` ist weg). Der UwUMail-Server schickt bisher nur Web Push; für Mitteilungen auf dem
iPhone fehlt noch ein Weg vom Server zu APNs. Bis dahin zeigt UwUNews nichts im Hintergrund an.

## Meilensteine

- [x] M1 Kern, M2 iOS-App (Übersicht, Sammlungen, Filter, Leser, OPML)
- [x] M3 Umstellung auf UwUMail (11.12.2026): Sync/Vault/Proto/eigener Abruf entfernt
- [ ] Mitteilungen per APNs vom UwUMail-Server
- [ ] Newsletter-Quellen: bisher nur Zusammenfassung, die Mail selbst zeigt UwUMail
- [ ] Aufbewahrung (`newsRetentionDays`) in den Einstellungen statt nur in UwUMail
