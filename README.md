# Fig Files

Fig Files is a native file manager built with AIR, CHK, and `pelican-chk`.

**Library change** — This version starts with empty Files, Shared, Trash, and Saved edits. Existing data stays on the original AIR channels. Export anything you need from the earlier version before switching. To collaborate again, import your files into this version and send new invitations. CHK profiles and your AirName stay in place.

## Run

Use the same RAMP workspace as Orange, with compatible sibling checkouts of `chk`, `pelican-chk`, `pelican_ui`, `ptsd`, and the native runtime crates. Fig Files depends on `../pelican-chk` and imports CHK through its public re-export. The manifest uses Orange’s local runtime patches, including the scene-aware iOS window lifecycle.

With Rust and the native prerequisites installed, run from `fig-files`:

```sh
cargo build --locked
cargo run --locked
```

The checked-in lockfile reflects the local RAMP workspace. Use compatible versions of the sibling crates.

For platform packaging and native development:

```sh
cargo piston dev macos
cargo piston dev ios
```

iOS development requires Xcode, a configured Cargo Piston developer identity, and access to the signing team in `Cargo.toml`. The iOS bundle identifier is `org.ramp.figfiles`; the macOS bundle identifier is `org.ramp.fig-files`. Platform and public notification registration settings are configured in the manifest; signing credentials are managed separately by Cargo Piston. Running the app does not deploy or upload a build.

## Files and folders

- Browse Files, Shared, Contacts, Trash, and Profile.
- In Files or a folder, **Upload** opens the file picker. Each file can be up to **8 MiB**. A single file opens in preview after upload. Uploading multiple files keeps you in the current folder.
- Tap **New folder**, enter a name, then tap **Create** to open the new folder automatically.
- Search file and folder names with the header search button. From Files, search covers the library; from a folder, it includes only that folder’s contents and descendants, including shared folders inside it. Results update as you type, and tapping a result opens it directly, matching CHK’s Contacts and Messages search. Contacts also search by name or AirName without a Continue step.
- Open a file to preview raster images, SVGs, PDFs (macOS/iOS), and UTF-8 text. File artwork appears while the preview loads. Text previews are limited to 16,000 characters. Use **Info → PDF pages** to jump to a page number.
- Open **Info** on a file or **Folder details** inside a folder. Edit the name directly and press **Save**. CHK validates the name and handles unsaved changes.
- **Overview** shows the item’s kind, size or item count, location, and access. Beneath it are **Share**, **Move**, and **Delete**, plus **Export file** for files. Shared files also have a **File contents** section. Delete asks for confirmation. Moving or deleting a shared root changes only your shortcut in Files. Moving or deleting a nested shared item affects everyone.
- Use **Info → Overview → Export file** to send the original bytes to the system share sheet. Available destinations depend on the platform. iOS includes Save to Files.
- Use **Send** on the Shared page to choose a file or folder, or use **Share** from a file’s Info page. Everyone who joins gets read and write access to the same item. Shared items remain accessible through shortcuts in Files.
- Permanent deletion removes an item and its descendants from the library. AIR may retain earlier encrypted history; this is not secure erasure.

The app starts with an empty library; it does not contain seeded demo files.

SVG previews support vector paths, text, gradients, and supported embedded raster images. Linked files/URLs, nested SVG images, and unusually complex documents are rejected with an export option. PDF previews use the native Apple renderer, preserving page orientation and crop boxes; password-protected PDFs require export to a PDF app. Other platforms can export PDFs. Preview images are bounded to 1600 pixels on their longest side and never replace the stored originals.

## Shared access

1. Open **Shared → Receive** to paste or scan an invitation link, or choose **Show my QR code** to display and share your AirName invitation. To copy the literal AirName, open **Profile → AirName → Copy**.
2. The sender opens **Shared → Send**, chooses a file or folder, searches and selects one or more contacts, and presses **Continue** to share read/write access. **New contact** opens the paste/QR page, then returns with that person selected.
3. Fig Files automatically joins items shared directly with the recipient’s AirName. Tap a row in **Shared** to open the file or folder immediately. After AIR confirms membership, a shortcut appears in **Files**. Everyone edits the same contents.

Shared presents one list of files and folders, whether you shared them or received access. **Send** and **Receive** are the main buttons. **Receive** uses CHK’s invitation text form with **Paste**, **Scan QR Code**, and **Show my QR code** actions. The information button opens **Saved edits**.

Sharing from file or folder details, including inviting someone to an existing shared item, reuses CHK’s new-message contact selector and built-in **New contact** form. Fig Files changes the outer title to **Share access** and the final action to file sharing. The selector includes saved profiles and people from existing sharing history. The selector offers **New contact** and **Create link**, with no empty-list message. Selected people appear as removable chips, and adding someone keeps existing selections. Selecting or saving a contact does not grant access; **Continue** sends the invitations to the selected people for the same shared item.

**Create link** in that selector is a separate choice. Before enabling a link, Fig Files explains that **anyone with the link can read and edit the file or entire folder, and forward the link**. Links do not expire and existing access cannot be revoked. Only confirming **Create link** enables this access. The link is made available to copy or share after AIR confirms its publication. Selecting contacts and pressing Continue does not enable link access.

Invitation links use `https://therampstack.com/fig-files/invite.html`. File-link capabilities stay in the URL fragment; the website does not receive file contents or tokens. Opening a file link shows **Join shared item** before receiving the shared channel or changing membership. Confirmed membership is required before adding the Files shortcut. Pending publication/join jobs are saved privately and resume after restart; failed jobs have an explicit retry action.

Sharing an **AirName** from Receive or Profile uses a contact invitation link. Opening it saves the contact privately and shows their Fig Files profile; it does not create a chat or share files. The CHK contact forms accept both plain AirNames and these links. The Receive QR encodes the contact invitation link.

iOS handles invitation links through CHK’s native app-link queue, with the custom `fig-files://` scheme as a website fallback. Universal links require the associated-domain entitlement in the installed signed build and the live Apple association file. The current native macOS runtime does not deliver app links; on Mac, use **Shared → Receive** to paste or scan.

**Contacts** reuses CHK’s Contacts home, with its **Search** button, **New Contact** action, and empty state: “No contacts yet. Get started by adding a friend.” **New Contact** opens CHK’s form to paste or scan an AirName and save a private profile. Contact pages retain CHK’s username, avatar, **About me**, and **AirName** controls, including **Copy** and **Display QR Code**. Fig Files adds **Share files** and the existing **Sharing history**. Choose a file or folder from **Share files**, then confirm **Share access** for that contact. Opening a contact or choosing a file never grants access.

**Profile** opens CHK’s **My profile** editor for your username, avatar, and **About me**. Its **AirName** section provides **Copy**, **Display QR Code**, and **Share**.

Contacts use CHK’s `Profile`, `PublicProfile`, and `Block` contracts. Fig Files adds collaborators to Contacts without replacing existing usernames, notes, or avatars.

Sharing a folder includes its active files, subfolders, and future additions. Everyone who joins can import files, create folders, rename and move items within the shared folder, replace file contents, and use **Shared Trash** to remove or restore items for everyone. **Info → File contents → Edit text** edits complete UTF-8 files up to 256 KiB; **Replace file** accepts one updated file up to 8 MiB and keeps the existing filename. Successful text saves stay in the editor, and failed saves retain the unsaved draft. Previews and exports work for shared items too. This is file-version collaboration, not live co-editing of individual keystrokes, PDF pages, or images.

The owner’s original entry becomes a shortcut to the shared item. Use **Move** or **Delete** under **Overview** on the shared root to manage your shortcut. Removing it leaves access through **Shared**. To add it back, use **Move → Add to Files**.

Each collaborator can invite another person to the **whole shared item**. Children of shared folders inherit access from the folder. A private folder containing a shared shortcut cannot be promoted to another shared folder. Share the existing shared item directly. All participants have read and write access. There are no access-revocation controls.

A shared item supports **128 entries and saved conflicting edits**, **32 MiB total**, **8 MiB per file**, **128 participants including the owner**, and **32 levels** of nesting. Trash and saved conflicts count against those limits. New writes and structural changes are validated as atomic contract actions. A stale file replacement preserves its bytes under **Edits to review** while leaving the current version unchanged. Applying a saved edit keeps the displaced current version for review; explicitly discarding a reviewed edit frees its space. This does not automatically merge text.

Submitted replacement and text-edit bytes are also stored privately under **Shared → information button → Saved edits** before the shared write is queued. These recovery drafts survive restart and can be exported, retried, or explicitly discarded. A draft can remain even after its edit has synced; it is not an error or delivery receipt. If a concurrent change causes a queued write to be rejected at confirmation—for example because the folder is full—the recovery draft remains available. Retrying uses the original base version and preserves conflicts instead of overwriting later edits.

An AirName identifies an AIR public identity. Orange and Fig Files normally have different app-local identities. Use the AirName displayed by the recipient's Fig Files installation. Invitations arrive inside Fig Files; Orange is unchanged.

## Storage and synchronization

Fig Files defines five AIR contracts in [air.rs](src/air.rs).

- `Vault` holds the private library index and shared-item shortcuts. `FileBlob` holds immutable private originals.
- `SharedSpace` holds one canonical shared tree, mutable file bytes, membership, and conflicting versions. Only this channel is shared. The sender's other files, private index, and private Trash remain private.
- `EditDraft` retains private recovery submissions and is never shared.
- `LinkJob` retains private invitation publication/join work and is never shared.

New Fig Files profiles use CHK’s public default. Existing accounts keep their saved visibility. Contacts use a public profile when available and a private contact record otherwise. Saving a contact does not send an invitation or grant access to files.

AIR authenticates every change. Only active participants can write or invite others; joining requires either an explicit membership invitation or a valid token from a deliberately enabled file link. Pending local changes appear immediately, and other participants see them after AIR synchronization. Offline updates are persisted for retry. Being queued locally is not confirmation that the server or another person has received a change.

Ramp supplies encrypted transport, local caching, and the persisted app identity. The local cache is not separately encrypted by Fig Files. This version has no account, identity recovery, or cross-device pairing UI; cloning one identity onto concurrent devices is unsupported. Initial promotion of a private subtree to a shared item spans two contracts and assumes one active installation of the private identity. Keep the app's cache and identity data to preserve library access.

Permanent deletion removes entries from the current index; encrypted AIR history can retain earlier data. Discarding a recovery draft hides it from recovery controls and does not securely erase history. Exports create uniquely named private temporary directories retained for the system share sheet and eventually cleaned by the operating system.

## Source layout

- [main.rs](src/main.rs) launches Fig Files with `pelican_chk::binary!`.
- [lib.rs](src/lib.rs) registers the app with `pelican_chk::run!` and defines navigation and CHK activities.
- [air.rs](src/air.rs) manages the file tree, shared editing, private drafts, invitations, and contact history.
- [preview.rs](src/preview.rs) handles file import, export, and previews.

`icon.png` is the generated native icon master. Cargo Piston derives platform sizes from it. Runtime vector branding, empty states, and semantic icons are in `resources/`; iOS launch resources are in `ios/`. See [the asset inventory and exact generation prompt](design/ASSETS.md).

The bright icon, logo, illustrations, and full-color file artwork remain app-owned assets. `Appearance::Dark` supplies the lime accent through CHK's supported theme configuration. Controls and navigation use CHK's standard rendering; there is no custom drawing layer or lower-level theme override.
