//! Essai : `cargo run --release -p gitword-render --example pages -- doc.docx sortie/`
//! Colore quelques paragraphes, met en page, cherche les pages colorées et en rend trois.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&a[1]).expect("lecture");
    let xml = gitword_render::document_xml(&bytes).unwrap();
    let (paras, slots) = gitword_diff::paragraphs_indexed(&xml);
    let marked: std::collections::BTreeSet<usize> = [3usize, 20, 40]
        .iter()
        .filter_map(|&i| slots.get(i).copied())
        .collect();
    println!("{} paragraphes, coloriés : {marked:?}", paras.len());
    let shaded = gitword_diff::shade_paragraphs(&xml, &marked, "C6F0CF");
    let bytes = gitword_render::replace_document_xml(&bytes, &shaded).unwrap();
    let t = std::time::Instant::now();
    let laid = gitword_render::Laid::open(&bytes).expect("ouverture");
    println!(
        "{} pages, mise en page {} ms",
        laid.page_count(),
        t.elapsed().as_millis()
    );
    let t = std::time::Instant::now();
    let pages = laid.pages_with_color([0xC6, 0xF0, 0xCF]);
    println!(
        "pages colorées : {pages:?} en {} ms",
        t.elapsed().as_millis()
    );
    let out = std::path::Path::new(&a[2]);
    std::fs::create_dir_all(out).unwrap();
    for &i in pages.iter().take(3) {
        let p = laid.render(i, 1.0).unwrap();
        let mut ppm = format!("P6\n{} {}\n255\n", p.width, p.height).into_bytes();
        for px in p.rgba.as_chunks::<4>().0 {
            ppm.extend_from_slice(&px[..3]);
        }
        std::fs::write(out.join(format!("p{}.ppm", i + 1)), ppm).unwrap();
    }
}
