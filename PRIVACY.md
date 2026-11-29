# Privacy

Lookout runs on your PC. Your files, the search index, clipboard history, screenshots and settings stay on your PC and are never uploaded. There is no account, no telemetry and no analytics.

Lookout uses the network only in the cases below.

**WebView2 runtime (only if missing).** Lookout's window needs Microsoft's WebView2 runtime. If your PC does not have it, the installer may download it from Microsoft. Microsoft sees the usual connection data (your IP address).

**Search by meaning (optional).** A model is downloaded only if you switch on "Search by meaning". Lookout then downloads the model, its tokenizer and `onnxruntime.dll` from huggingface.co and files.pythonhosted.org. Your files and queries are not sent. Those hosts see the usual connection data (your IP address).

**Updates (optional, manual).** Lookout never checks for updates by itself. It connects to github.com only when you click "Check for updates" or "Download and install" in Settings, and it only receives files: a small `latest.json` describing the newest version, and the installer if you choose to install it. Nothing about you, your PC or your files is sent (no telemetry, no machine ID). The update's signature is checked before it is installed; if the check or the download fails, nothing changes. GitHub sees the usual connection data (your IP address).

The text of recent searches (at most 50, never text that looks like a secret) is kept encrypted on your PC. "Remember my searches" and "Delete search history" are in Settings > Privacy.

Notes you save with `note:` (at most 500 of 2,000 characters each) are kept in the same encrypted database on your PC, with keys and card numbers masked. They are not put in the file or content index, the search history, add-ons or the command line. The 20 most recently deleted notes stay there so a delete can be undone; "Delete all notes" in Settings > Privacy deletes every note, and "Delete my data" deletes them too. A note you copy goes to the Windows clipboard, so clipboard history can keep it.

**Copied text (Clipboard add-on).** While the add-on is on, it keeps the text you copy, encrypted on your PC. By default it keeps up to 100 clips for 7 days. Clips you pin never expire and do not count towards the 100. Keys, tokens, card numbers and similar secrets are masked when detected, before the clip is stored; detection can miss some. Nothing is recorded while Lookout is paused, after "Ignore next copy", from programs you told it to ignore, or when a password manager asks not to be recorded.

**Copied pictures (on by default with the Clipboard add-on; you can turn them off).** If you allowed the add-on while this was off by default, it stays off. While "Keep copied images" in Settings > Privacy is on, the Clipboard add-on keeps the last 20 images you copy, each at most 5 MB (larger ones are not kept), for 24 hours or less. Each is stored encrypted next to your text clips. Images are **not** checked for secrets, so a screenshot of a password is kept as it is. The same pause, "Ignore next copy", ignored programs and password-manager exclusions apply as for text. An image is not recorded when the copy also holds text. Expired images are removed while the add-on runs, or the next time it starts. Deleting an image cannot be undone. "Delete clipboard history" (type `clip clear`) and "Delete my data" delete them, and so does turning the setting off.

Dragging an image out writes an **unencrypted** copy to `Lookout-drag` in your Windows temp folder, so the other program can read it. It is removed after an hour, when the image or the history is deleted, and when Lookout closes (after a crash, at the next start). Copies other programs made are theirs.

**Saved files and folders.** The paths you choose with "Save" are kept in the encrypted database on your PC until you remove them or use "Delete my data". File Explorer's own pinned list is not read.

**Browser bookmarks (off until you turn them on).** While "Search browser bookmarks" is on, Lookout reads the bookmarks of the browsers you tick (Chrome, Edge, Brave, Vivaldi and Firefox, every profile it finds; for Chrome and Edge also the separate file of bookmarks kept only in your signed-in account, when a profile has one) so you can find them by title, and reads them again when they change. It only reads; it changes nothing in your browser. History, cookies and passwords are never read. Firefox keeps bookmarks and history in one file (`places.sqlite`), so Lookout copies it to your Windows temp folder, reads only the bookmarks from the copy and deletes the copy at once (one left by a crash is deleted at the next start). Titles and addresses are held in memory only: not in the search index on disk, not in logs, and not given to add-ons or the command line. Turning the setting off removes them from memory. Nothing is sent anywhere; opening a bookmark hands its address to your default browser. If you pin a bookmark, its address (not its title) is saved with your pinned items in the encrypted database, and stays there like any pinned web address. An address you copy goes to the Windows clipboard, so clipboard history can keep it.

**Open windows.** Typing `win ` reads the titles of open windows to list them. Titles stay in memory: they are not stored, logged or given to add-ons or the command line, and a `win ` search is not kept in the search history.

**Web search (off until you choose an engine).** The words you type are sent only when you press Enter on a web search result, and only to the engine you chose (DuckDuckGo, Google or Bing), through your default browser. Lookout sends nothing while you type, and text that looks like a secret is never offered for search. Until you choose an engine, nothing is sent.

**Screenshot overlay.** While the overlay is open, it works on one frozen picture of your screens, held in memory only. The picture is dropped when the overlay closes; only the part you chose is then copied, saved or edited, as you asked.

Nothing is indexed until you pick folders. "Delete my data" and "Delete meaning data" in Settings delete what Lookout built, and the uninstaller can remove all application data.
