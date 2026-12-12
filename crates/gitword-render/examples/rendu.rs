//! Essai : `cargo run --release -p gitword-render --example rendu -- doc.docx sortie/ [échelle]`
//! Rend toutes les pages en PNG, sans rien colorer.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&a[1]).expect("lecture");
    let scale: f32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let laid = gitword_render::Laid::open(&bytes).expect("ouverture");
    println!("{} pages", laid.page_count());
    let out = std::path::Path::new(&a[2]);
    std::fs::create_dir_all(out).unwrap();
    for i in 0..laid.page_count() {
        let p = laid.render(i, scale).unwrap();
        image::RgbaImage::from_raw(p.width, p.height, p.rgba)
            .unwrap()
            .save(out.join(format!("p{}.png", i + 1)))
            .unwrap();
    }
}
