# Changelog

## [1.0.0-rc.26] - 2027-01-02

### Added

- Filehelm now reopens the way you left it. The window returns to its size and position, maximized if it was, and the pane you were using is active again. If its monitor is no longer connected, the window opens on one that is.
- Tabs now remember every selected file and folder instead of only a single one, both after a restart and when you switch tabs or go Back and Forward.

## [1.0.0-rc.25] - 2027-01-02

### Added

- File lists now have an **Ext** column before **Size**. Click it, press **Ctrl+4**, or choose **View → Sort by extension** to sort by file extension. Click again to reverse the order.

### Changed

- After sorting or filtering, a selected file that would be off the first page now appears in the middle of the list instead of at the bottom edge, so you can see the files around it.

## [1.0.0-rc.24] - 2027-01-02

### Added

- Rename a file or folder directly in the list, as in File Explorer: click the name of the selected item again after a short pause. **Enter** or clicking elsewhere saves the name, and **Esc** cancels. **F2** still opens the rename dialog.

### Changed

- Holding the right mouse button now opens the context menu after 0.4 seconds instead of 2.

## [1.0.0-rc.23] - 2027-01-01

### Added

- Press **Alt+F9** to unpack the selected ZIP, 7z, and RAR archives. The **Unpack files** dialog lets you choose the destination, which files to unpack, whether to keep folders and overwrite existing files, and whether each archive gets its own folder. Split RAR archives are supported.
- The right-click menu of ZIP, 7z, and RAR files now has **Extract files…**, **Extract here**, and **Extract to** a folder named after the archive. If WinRAR or 7-Zip is installed, its own menu appears there too.
- ZIP files compressed with Deflate64, BZip2, or PPMd can now be extracted.

### Changed

- Filehelm no longer needs the Visual C++ Redistributable.

## [1.0.0-rc.22] - 2027-01-01

### Fixed

- **Compare folders** no longer shows identical files as newer when one side is on a drive that rounds dates, such as a FAT or exFAT USB stick. Edits made moments apart on ordinary drives still count as newer.
- Calculated folder sizes now clear when Filehelm sees the folder change, instead of showing an outdated number. Sizes of other folders stay.

## [1.0.0-rc.21] - 2027-01-01

### Added

- Pasting copied files or folders into the folder they came from now makes a duplicate named like `notes - Copy.txt` instead of showing an error.
- The path field now accepts quoted paths and variables such as `%APPDATA%`. Entering the path of a file on a local drive opens its folder with the file selected, or browses it if it is a ZIP.

### Changed

- Entering only a drive letter such as `C:` in the path field now always opens the root of that drive.

### Security

- Files extracted from a ZIP that was downloaded from the internet now keep that mark, so Windows can still warn you before running them.

## [1.0.0-rc.20] - 2027-01-01

### Fixed

- **Find Files** now searches a chosen folder that is itself a junction or symlink instead of finding nothing. Links inside it are still skipped.
- **Containing text** now matches big-endian UTF-16 files that start with a byte order mark.
- **Pack to ZIP** now suggests the full name of a folder that contains a dot, such as `my.project.zip` for `my.project`.
- Open tabs and other workspace settings are now saved when Windows shuts down, restarts, or signs you out.
- A damaged undo history no longer blocks later operations from being recorded. Filehelm sets the damaged file aside and starts a new history.

## [1.0.0-rc.19] - 2027-01-01

### Added

- Filehelm now checks for updates when it opens and every 30 minutes while it runs, without interrupting you.
- When a new version is available, an **Update to** button appears in the menu bar (**Alt+U**). One click downloads, verifies, and installs the update, then reopens Filehelm with your workspace.

### Changed

- **File → Update** is now **File → Check for updates**.
- A downloaded update waits for open dialogs to close before it restarts Filehelm.

## [1.0.0-rc.18] - 2027-01-01

### Fixed

- **Pack to ZIP** now reports junctions and symlinks as skipped instead of marking them **Packed**, and notes how many links inside selected folders were left out. The **Transfers** panel stays open when any item was skipped, and a selection of only links no longer creates an empty archive.
- Packing to ZIP now stores each file's modified date instead of 1980-01-01, and extracting restores the dates stored in the archive.
- Typing AltGr characters such as `@`, `£`, and `µ` on Nordic and other keyboard layouts no longer triggers Ctrl shortcuts.
- Scripts and programs opened from Filehelm now start in their own folder.

## [1.0.0-rc.17] - 2026-11-21

### Added

- **Find Files (`Alt+F7`)** now matches folders as well as files (when content and size filters are inactive), labeling folder matches in the results list.
- Added **Selected folder(s) / active folder** as the default **In** scope so selecting a folder in the active pane and pressing `Alt+F7` searches inside that selected folder directly.
- Added a **Levels** depth selector (`All levels`, `Level 1` through `Level 5`) to limit how many subfolder levels are searched.

## [1.0.0-rc.16] - 2026-11-21

### Added

- Added **Containing text** search (with **Match case** toggle) to **Find Files (`Alt+F7`)**, streaming bounded chunks up to 16 MiB per file across UTF-8 and UTF-16 LE text files while automatically skipping binary files and respecting **Stop**.
- Added **Size** and **Modified** preset filters to **Find Files** (allowing filename-only, content-only, or combined searches).
- Added direct result actions in **Find Files**: **Quick View (`F3`)**, **Copy path (`Shift+Alt+C`)**, and **Open in opposite pane**.

## [1.0.0-rc.15] - 2026-11-21

### Added

- Added **Swap panes (`Ctrl+U`)** and **Mirror to opposite pane (`Ctrl+=`)** for fast dual-pane navigation (also in the View menu).
- Added **Bookmarks & Known Folders (`Ctrl+B`)** for single-pane quick jumps to Windows Known Folders (**User Profile**, **Desktop**, **Downloads**, **Documents**) and up to 32 saved bookmarks persisted in workspace settings.
- Added **Select by pattern (`Num +`)**, **Deselect by pattern (`Num -`)**, and **Invert selection (`Num *` / `Ctrl+Shift+I`)** with wildcard (`*`, `?`) and case-insensitive substring matching.

## [1.0.0-rc.14] - 2026-11-21

### Added

- Added live total selected size and active drive free space to each pane's footer.
- Added on-demand recursive folder size calculation (**Space** on a focused folder, **Alt+Shift+Enter** or **View → Calculate folder sizes** for all visible folders, and item/folder context menu actions) running in a bounded, cancellable background worker that skips directory junctions and symlinks and enables sorting folders by **Size** (`Ctrl+2`).

## [1.0.0-rc.13] - 2026-11-21

### Added

- Pressing **F3** (Quick View) on a `.zip` file now shows an instant summary of its contents (file/folder counts, total uncompressed size, and up to 500 entries) directly from the ZIP central directory without decompressing.

## [1.0.0-rc.12] - 2026-11-21

### Changed

- The **Transfers** panel now closes automatically once an auto-opened ZIP pack or extract job finishes cleanly (staying open if an error or cancellation occurred, or if opened manually via `Ctrl+J`).

## [1.0.0-rc.11] - 2026-11-21

### Changed

- Packing to ZIP and extracting from ZIP now automatically open the **Transfers** panel so the live progress bar, bytes processed, percentage, and estimated time remaining are immediately visible (and the main window footer also displays live percentage and ETA).
- Marked temporary ZIP staging folders with `FILE_ATTRIBUTE_HIDDEN` so they stay out of the way in the destination pane while packing or extracting.

## [1.0.0-rc.10] - 2026-11-21

### Added

- Added **Pack to ZIP…** (`Alt+F5`, View menu, and item context menu) to compress selected disk files and folders into a `.zip` archive through the Transfers queue with streamed Deflate writes, ZIP64 support, progress, cancellation, and atomic no-overwrite publishing.
- Added **Quick View (`F3`) inside ZIP archives**, streaming bounded text (up to 128 KiB) and image (up to 24 MiB) previews directly from archive members without extracting to disk.

## [1.0.0-rc.9] - 2026-11-21

### Added

- Added extension-aware Windows file-type icons cached per lowercase extension with zero per-row disk I/O.
- Added a **Show hidden items** toggle (`Ctrl+H` and **View → Show hidden items**), persisted in workspace settings, with muted text styling for hidden/system rows and a hidden-item count in the pane footer when hidden.

## [1.0.0-rc.8] - 2026-11-21

### Changed

- Right-clicking a file or folder now toggles its selection, and holding and dragging the right mouse button across rows selects or deselects them continuously.
- Holding the right mouse button in place for 2 seconds opens the item or folder context menu (and preserves selection if held on an already-selected item); `Shift+F10` and the Menu key still open it immediately.

## [1.0.0-rc.7] - 2026-11-21

### Added

- Added a right-click and keyboard (`Shift+F10` / Menu key) context menu for file lists, with item, folder-background, and ZIP archive actions.
- Added everyday Windows shell actions from both the context menu and View menu: **Copy path(s)** (`Shift+Alt+C`), **Open in Terminal** (`Alt+T`, preferring Windows Terminal with PowerShell/cmd fallback), **Open in File Explorer** (selecting the focused item), and **Properties** (`Alt+Enter`).

## [1.0.0-rc.6] - 2026-11-18

### Fixed

- The File menu bar and dropdown now follow the effective theme, including Windows dark mode when Filehelm is set to System.

## [1.0.0-rc.5] - 2026-11-18

### Added

- File → Update now downloads and verifies the matching Windows package, installs it, and reopens Filehelm. It supports both MSI installations and portable copies.
- Update installation waits for active and queued file transfers to finish, and saves the workspace before closing Filehelm.

## [1.0.0-rc.4] - 2026-11-18

### Fixed

- Fixed stale drive-button lettering after resizing or moving the pane divider, including at 125% display scaling.

## [1.0.0-rc.3] - 2026-11-18

### Added

- Added a File menu with appearance settings, an on-demand GitHub release check, and an About dialog with the running version.
- Added download links for newer releases with a Windows installer and portable ZIP. Stable builds check for stable updates, and prerelease builds also check for newer prereleases.

## [1.0.0-rc.2] - 2026-11-18

### Added

- Added per-pane drive buttons for assigned drive letters, with the current drive highlighted and an overflow menu for narrow panes.
- Added Ctrl+D to open the active pane’s drive menu. Drive letters refresh when the app is activated, when Windows reports a device change, and on manual refresh.

## [1.0.0-rc.1] - 2026-11-18

### Added

- Added the Filehelm Windows x64 per-user MSI, Start menu shortcut, and portable ZIP.
- Added version-triggered Windows package verification and GitHub Releases publication.
- Pinned the Rust toolchain used for local and GitHub release builds.

### Changed

- Renamed the application to Filehelm and added a native icon and Windows version information.

### Fixed

- Improved file-list column sizing in narrow panes and validated the main layout at 100%, 150%, and 200% scaling.

## [0.11.0] - 2026-11-18

### Added

- Added Ctrl+Z and Operation History for confirmed file renames, batch renames, and same-volume moves, including completed items from canceled operations.
- Added per-file undo review with file identity, metadata, folder, and destination checks and a no-overwrite restore.
- Added bounded local history that survives restarts and records restored items.

## [0.10.0] - 2026-11-18

### Added

- Added Windows file cut, copy, and paste for disk panes, with support for multiple files and folders and cut highlighting.
- Added native drag-and-drop into and between file lists with destination and copy or move feedback.
- Routed clipboard and drop operations through Transfers, including items from multiple source folders.

## [0.9.0] - 2026-11-18

### Added

- Added read-only ZIP and ZIP64 browsing in either pane, including nested folders, filtering, sort, history, and tab restore.
- Added F5 extraction through the Transfers queue, with streamed writes, progress, cancellation, per-item outcomes, and protection for existing destination names.
- Added archive source rechecks, safe member path validation, and staging to keep incomplete or corrupt items out of the final destination.

## [0.8.0] - 2026-11-18

### Added

- Added Batch Rename for selected files, with literal replacement, prefix and suffix rules, sequence numbering, and optional extension preservation.
- Added a virtual side-by-side preview that flags invalid names, duplicate targets, occupied destinations, and unsupported selections.
- Added file identity and destination rechecks, no-overwrite renames, and per-file results when a batch finishes or stops.

## [0.7.0] - 2026-11-18

### Added

- Added an F3 Quick View window for read-only text, JPEG, PNG, and GIF previews, with file details and an Open action.
- Added keyboard navigation through visible files while preserving the source pane's selection and scroll position.
- Added bounded background reads and image decoding, with superseded previews discarded when switching files or closing the viewer.

## [0.6.0] - 2026-11-18

### Added

- Added a modeless Find Files window for recursive, case-insensitive filename and wildcard searches under one or both active folders.
- Added streaming results, Stop, and a skipped-folder summary. Searches run on demand and skip directory junctions and other linked folders.
- Added a shortcut from each result to a new tab on its source side, with the matching file selected.

## [0.5.0] - 2026-11-18

### Added

- Added a serial queue for F5 copies, F6 moves, and reviewed copies that retains the confirmed paths and checks reviewed jobs when they start.
- Added a modeless Transfers panel with Windows progress estimates, per-item outcomes, and recent session history.
- Added queue pause and resume, removal of waiting transfers, active cancellation requests, and retry with original-file and destination checks.

## [0.4.0] - 2026-11-18

### Added

- Added a comparison of immediate folder contents with case-insensitive name matching and filters for missing, newer, and metadata-matched entries.
- Added cancellable byte comparison for selected regular-file pairs and a command to open matching folders in both panes.
- Added directional copy review with exact destination names, replacement labels, stale-plan checks, and Windows copy confirmation.

## [0.3.0] - 2026-11-18

### Added

- Added independent folder tabs in each pane with keyboard shortcuts and per-tab Back and Forward history.
- Added named folder pairs with a picker that previews both paths before opening them.
- Added startup restore for both tab strips and their active tabs, filters, and view positions. Existing 0.2.0 workspaces open with one tab per pane.

## [0.2.0] - 2026-11-18

### Added

- Added live folder updates with selection, scroll position, and in-progress path edits preserved.
- Added F2 rename, F7 new folder, and Delete to recycle with a separate Windows warning when permanent deletion is required.
- Added per-pane filename filtering and sortable Name, Size, and Modified columns, also available from the keyboard.
- Added automatic workspace restore for both folder paths, sort, divider position, and theme, with a `--no-workspace` option for temporary sessions.

## [0.1.0] - 2026-11-18

### Added

- Added an initial native Windows 11 file manager with two resizable virtual file lists, editable paths, and keyboard navigation.
- Added background browsing for local and UNC folders, early rows during large scans, and protection against late results from superseded paths.
- Added F5 copy and F6 move between panes with destination confirmation and Windows Shell conflict handling.
- Added system, light, and dark themes, per-monitor DPI handling, and Microsoft Active Accessibility names for both folder paths and lists.
