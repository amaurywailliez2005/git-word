# Corrections apportées à WordCraft

Copie de `crates/layout` de [storytold/wordcraft](https://github.com/storytold/wordcraft)
à la version `286aa144262585486645b852ae64dd36ece6478b`. Seule cette brique est copiée ; les
autres viennent toujours du dépôt d'origine (voir `[patch]` dans le `Cargo.toml` racine).

## Image flottante qui déborde en bas de page

Une image flottante habillée « haut et bas », placée par rapport à son paragraphe, qui ne tient
plus sous lui en bas de la page : Word envoie le paragraphe et l'image en page suivante.
WordCraft laissait le paragraphe en bas de page et dessinait l'image par-dessus le pied de page.

- `src/flow.rs` : `Flow::float_past_bottom` et son appel dans `place_para_in_flow`.
- `src/floats.rs` : `AnchoredFloat::rect`.
- `src/tests.rs` : `top_and_bottom_float_past_the_page_bottom_moves_its_paragraph_on`.

Pour revenir à WordCraft d'origine (quand il aura la même correction), retirer la section
`[patch."https://github.com/storytold/wordcraft"]` du `Cargo.toml` racine et ce dossier.
