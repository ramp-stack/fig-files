Fig Files native App Store screenshot workflow

This workflow copies the current app into target/store-capture and uses fictional
in-memory AIR records. The app's production pages, theme, fonts and file previews
render normally in iOS Simulator. It never edits the production app or shared crates.

From the Fig Files project directory:

1. python3 scripts/app-store-screenshots/prepare.py
2. cargo build --offline --manifest-path target/store-capture/Cargo.toml --bin fig-files-store-capture --target aarch64-apple-ios-sim --target-dir target/store-capture-build
3. python3 scripts/app-store-screenshots/package.py
4. Boot the three iOS 18.5 simulators listed in capture.py (update IDs if necessary).
5. python3 scripts/app-store-screenshots/capture.py
6. swiftc -module-cache-path target/store-capture/swift-cache scripts/app-store-screenshots/export.swift -o target/store-capture/export-screenshots
7. target/store-capture/export-screenshots app-store-screenshots/Fig-Files-App-Store-Screenshots target/store-capture/raw-screenshots

The packaging step uses the app's existing Piston iOS staging resources.
The capture app has the separate bundle ID org.ramp.figfiles.store-capture.
The export validates dimensions, opaque sRGB output and screen-specific OCR text.
Original Simulator PNGs are kept in the raw-screenshots directory.
Visually inspect every screen before delivery, especially selected tabs and previews.

To replace only selected screens:
python3 scripts/app-store-screenshots/capture.py --screens shared contacts

The folder names map to Apple screenshot slots. No images are uploaded by these scripts.
