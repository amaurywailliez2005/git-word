<p align="center"><img src="assets/logo.svg" width="96" alt="Logo Git Word"></p>

# Git Word

Versionnage visuel d'un document Word : on ouvre (ou glisse) un document, on voit côte à côte l'ancienne et la
nouvelle version (texte, tableaux, images), on enregistre une version, on étiquette « Version 2.0 », on revient
en arrière ou on exporte en Word ou en PDF. Git Word suit un document à la fois.

Application de bureau en Rust (egui) pour Windows, macOS et Linux. L'historique est rangé dans un dossier caché
`.gitword` à côté du document.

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
