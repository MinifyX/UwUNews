# UwUNews

iOS-App zu News in UwUMail: Rust-Kern (UniFFI) plus iOS-26-App in SwiftUI. Der UwUMail-Server holt die Feeds und hält alles; die App zeigt an (`urn:uwumail:jmap:news`, UwUMail-Server `docs/news.md`).

## Layout
- `crates/uwunews-ffi`: die einzige Crate. `login.rs` (Mit UwUMail anmelden: OAuth + PKCE → App-Passwort, wie UwUMail-Client `uwumail_login.rs`), `jmap.rs` (Session, Methodenaufrufe), `cache.rs` (SQLite nur als Kopie), `lib.rs` (UniFFI-`Engine`)
- `bindings/swift`: Swift-Paket `UwUNewsCore`; `ios/`: App (XcodeGen, `ios/project.yml`)
- `docs/plan.md` (Plan/Stand); kein CHANGELOG, noch keine Tags

## Befehle
- `cargo test -p uwunews-ffi [filter]`; Integrationstests in `crates/uwunews-ffi/tests/integration` gegen einen Fake-UwUMail-Server auf 127.0.0.1 (`Engine::connect` statt Browser-Anmeldung)
- iOS (nur Mac mit Xcode 27, XcodeGen; am Mac von Mini `PATH=/opt/homebrew/opt/rustup/bin:$PATH`, sonst findet das Skript kein cargo): `scripts/build-apple.sh` -> `cd ios && xcodegen generate` -> Build/Simulator
- Nur Bindings neu erzeugen: `scripts/bindings.sh` (Mac). Unter Linux: `cargo build -p uwunews-ffi --features bindgen`, dann `target/debug/uniffi-bindgen generate target/debug/libuwunews_ffi.so --no-format --language swift --out-dir …` und nur `UwUNewsCore.swift` übernehmen
- `scripts/strings.py <roh> ios/UwUNews/Resources/Localizable.xcstrings` (Übersetzungen; neue Texte ins `EN`-Dict), `scripts/art.py` (Nyu-Sticker, App-Icon; braucht cairosvg)

## Fallen
- Nie von Hand editieren: `bindings/swift/Sources/UwUNewsCore/UwUNewsCore.swift` (in git, generiert; geändert -> mitcommitten)
- Generiert und gitignored: `ios/UwUNews.xcodeproj/` (Änderungen in `ios/project.yml`; `ios/UwUNews/Resources/Info.plist` mitziehen), `bindings/swift/build/` (XCFramework), `build/`
- Nach Änderung an der UniFFI-Schnittstelle immer Bindings neu erzeugen, sonst passen Swift und Rust-Lib nicht zusammen
- iOS-Build und Xcode laufen nicht auf dem Linux-Host; dort nur Rust prüfen. Swift prüft CI nicht
- Mitteilungen: der Server kann noch kein APNs, die App ruft nichts im Hintergrund ab

## Security
- Kritisch: `login.rs` (Endpunkte nur auf dem https-Origin des Servers, `state`/`iss` prüfen), `jmap.rs` (App-Passwort nur an den Server, keine Redirects), Leser-WebView (kein JS, CSP)
- Vor jedem Feature-Release den globalen Subagent `security-reviewer` über den Bereich seit dem letzten Tag laufen lassen; Ergebnis nach `docs/security-review-<version>.md`
