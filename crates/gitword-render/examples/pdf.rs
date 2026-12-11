//! Essai : `pdf doc.docx sortie.pdf`
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = std::time::Instant::now();
    let pdf = gitword_render::to_pdf(&std::fs::read(&a[1]).unwrap()).unwrap();
    std::fs::write(&a[2], &pdf).unwrap();
    println!("{} octets en {} ms", pdf.len(), t.elapsed().as_millis());
}
