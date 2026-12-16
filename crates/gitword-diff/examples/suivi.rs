//! Essai du suivi des modifications sur de vrais fichiers :
//! `cargo run -p gitword-diff --example suivi -- ancien.xml nouveau.xml sortie.xml`
//! écrit la sortie, et `… --example suivi -- texte fichier.xml` affiche ses paragraphes.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, file] if cmd == "texte" => {
            let xml = std::fs::read(file).expect("lecture");
            for p in gitword_diff::paragraphs(&xml) {
                println!("{}", p.display());
            }
        }
        [old, new, out] => {
            let (a, b) = (
                std::fs::read(old).expect("ancien"),
                std::fs::read(new).expect("nouveau"),
            );
            let t = std::time::Instant::now();
            let xml = gitword_diff::tracked_changes(&a, &b, "Git Word", "2026-12-16T00:00:00Z")
                .expect("suivi");
            eprintln!("{} ms", t.elapsed().as_millis());
            std::fs::write(out, xml).expect("écriture");
        }
        _ => eprintln!("usage : suivi ancien.xml nouveau.xml sortie.xml | suivi texte fichier.xml"),
    }
}
