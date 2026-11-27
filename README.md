# ACO media tools

The media apps of the ACO desktop, installed together. Each app lives in its own repository and works on its own;
this repository only groups them and provides the meta package.

| App | Repository | Package |
| --- | --- | --- |
| Musik – library, player bar, mini player, MPRIS | [aco-music](https://github.com/Akademie-Olympia/aco-music) | `aco-arch-dotfiles-music` |
| Video – player with subtitles, audio tracks, resume | [aco-video](https://github.com/Akademie-Olympia/aco-video) | `aco-arch-dotfiles-video` |
| Bilder – viewer, gallery, compare, crop, rename | [aco-images](https://github.com/Akademie-Olympia/aco-images) | `aco-arch-dotfiles-images` |

Shared code: [aco-common](https://github.com/Akademie-Olympia/aco-common). The PDF viewer
([aco-pdf](https://github.com/Akademie-Olympia/aco-pdf)) and the editor ([aco-edit](https://github.com/Akademie-Olympia/aco-edit))
are separate tools and not part of this group.

```bash
aco install media                                    # or: sudo pacman -S aco-arch-dotfiles-media-tools
curl -fsSL …/install.sh | bash -s -- --with media    # during the installation
```

All apps are native (Rust, GTK 4, libadwaita), follow the ACO theme, start on demand and run nothing in the
background. [MIT licence](LICENSE).
