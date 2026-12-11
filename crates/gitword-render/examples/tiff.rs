//! Essai : convertit les TIFF d'un docx et écrit le résultat.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&a[1]).unwrap();
    let out = gitword_render::convert_tiffs(&bytes).expect("pas de TIFF");
    std::fs::write(&a[2], out).unwrap();
}
