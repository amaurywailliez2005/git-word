<p align="center"><img src="assets/logo.svg" width="96" alt="Logo Git Word"></p>

# Git Word

Versionnage visuel de documents Word : on ouvre un dossier, on voit côte à côte l'ancienne et la nouvelle version
de chaque document (texte, tableaux, images), on sauvegarde une version, on étiquette « Version 2.0 », on revient
en arrière ou on exporte en Word ou en PDF.

Application de bureau en Rust (egui) pour Windows, macOS et Linux. L'historique de chaque dossier est rangé dans un
dossier caché `.gitword`.

## Organisation

| Brique | Rôle |
| --- | --- |
| `apps/gitword` | L'application (fenêtres) |
| `crates/gitword-core` | Dossiers suivis, documents, verrou Word |
| `crates/gitword-store` | Historique `.gitword` (Git) |
| `crates/gitword-diff` | Comparaison de versions |
| `crates/gitword-render` | Lecture et affichage Word (briques WordCraft) |
| `crates/gitword-update` | Mises à jour automatiques |

## Compiler

```
cargo run -p gitword
```

Sous Linux : `sudo apt install libgtk-3-dev libxkbcommon-dev`.

## Crédits

Le rendu des documents s'appuiera sur les briques de [WordCraft](https://github.com/storytold/wordcraft)
(MIT OU Apache-2.0).
