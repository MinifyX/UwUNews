# UwUNews

<img src="docs/icon.svg" width="96" align="right" alt="">

Die iOS-App zu **News in UwUMail**: Quellen, Sammlungen und Filter-Feeds lesen.
Die Feeds holt dein UwUMail-Server, einmal für alle Geräte; gelesen und gemerkt
sind in UwUNews, im Webmail und in der UwUMail-App gleich. Angemeldet wird wie im
UwUMail-Client mit „Mit UwUMail anmelden“, danach hält UwUNews nur ein
App-Passwort. Ist News auf dem Server aus, sagt die App das.

iOS 26 (SwiftUI, Liquid Glass) mit einem kleinen Rust-Kern.

| Wo | Was |
|---|---|
| [`docs/plan.md`](docs/plan.md) | Plan, Datenmodell, Meilensteine |
| `crates/uwunews-ffi` | die `Engine` für Swift (UniFFI): Anmeldung, JMAP, SQLite-Kopie |
| `bindings/swift` | Swift-Paket `UwUNewsCore` um das XCFramework |
| `ios/` | die App (XcodeGen) |

## Prüfen

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## iOS bauen

Braucht Xcode 27, Rust mit den iOS-Targets und XcodeGen.

```sh
scripts/build-apple.sh          # Rust-Kern als XCFramework + Swift-Bindings
cd ios && xcodegen generate     # UwUNews.xcodeproj
open UwUNews.xcodeproj
```

Das eigene Team und eine eigene Bundle-ID gehören in
`ios/Config/UwUNews.local.xcconfig` (nicht eingecheckt):

```
DEVELOPMENT_TEAM = ABCDE12345
UWUNEWS_BUNDLE_ID = com.example.uwunews
```

Die Nyu-Sticker und das Icon zeichnet `scripts/art.py` neu.

## Lizenz

GPL-3.0-or-later. Die Schrift UwU Sans steht unter der SIL Open Font License
(`ios/UwUNews/Resources/Fonts/OFL.txt`).
