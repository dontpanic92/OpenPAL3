use std::fs::File;

use common::SeekRead;
use packfs::cpk::CpkArchive;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: list_cpk <archive.cpk>")?;
    let file = File::open(path)?;
    let reader: Box<dyn SeekRead> = Box::new(file);
    let mut archive = CpkArchive::load(reader)?;
    for path in archive.full_paths()? {
        println!("{path}");
    }
    Ok(())
}
