//! Essai sur un vrai dossier : `cargo run --release -p gitword-store --example essai -- <dossier>`.
use gitword_store::Store;
use std::time::Instant;

fn main() {
    let root = std::path::PathBuf::from(std::env::args().nth(1).expect("dossier"));
    let scan = gitword_core::scan_word_files(&root, &mut |_| {}).unwrap();
    let names: Vec<String> = scan.files.iter().map(|f| f.relative.clone()).collect();
    let store = Store::open(&root).unwrap_or_else(|| Store::init(&root).unwrap());
    let t = Instant::now();
    let v = store.save("Essai", "", &names, &mut |_, _| {}).unwrap();
    println!(
        "sauvegarde {} : {} documents en {:.1} s",
        v.id,
        v.files.len(),
        t.elapsed().as_secs_f32()
    );
    let t = Instant::now();
    for (rel, e) in &v.files {
        let rebuilt = store.rebuild(e).unwrap();
        let orig = std::fs::read(root.join(rel)).unwrap();
        // Même contenu, partie par partie.
        let mut a = zip::ZipArchive::new(std::io::Cursor::new(&rebuilt)).unwrap();
        let mut b = zip::ZipArchive::new(std::io::Cursor::new(&orig)).unwrap();
        assert_eq!(a.len(), b.len(), "{rel}");
        for i in 0..b.len() {
            use std::io::Read;
            let (mut x, mut y) = (Vec::new(), Vec::new());
            let name = b.by_index(i).unwrap().name().unwrap().to_string();
            b.by_index(i).unwrap().read_to_end(&mut y).unwrap();
            a.by_name(&name).unwrap().read_to_end(&mut x).unwrap();
            assert!(x == y, "{rel} {name}");
        }
    }
    println!(
        "reconstruction vérifiée en {:.1} s",
        t.elapsed().as_secs_f32()
    );
}
