# ACO media tools

Native apps (Rust, GTK 4, libadwaita) that look and behave like the rest of the ACO desktop and follow its theme:

| App | Command | What it does |
| --- | --- | --- |
| Musik | `aco-music` | Library from the music folder (tags and covers via lofty), albums, artists, search, player bar, mini player, MPRIS (control centre card, media keys) |
| Video | `aco-video` | GStreamer playback via gtk4paintablesink, floating controls, subtitles (embedded and `.srt` next to the file), audio tracks, resume |
| Bilder | `aco-images` | View and zoom, folder gallery, compare 2–4 side by side, rotate, crop, save or save as copy, rename, trash, wallpaper, slideshow |
| PDF | `aco-pdf` | poppler rendering, zoom and page width, go to page, search with highlights, password-protected files |
| Editor | `aco-edit` | GtkSourceView: syntax colours, search and replace, go to line, unsaved-changes prompt |

Build: `cargo build --release --workspace`. Package recipe: `packaging/arch/PKGBUILD`. [MIT licence](LICENSE).
