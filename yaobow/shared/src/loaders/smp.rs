use packfs::cpk::CpkArchive;

pub fn load_smp(data: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    let mut cpk = CpkArchive::load(Box::new(std::io::Cursor::new(data)))?;
    let mut content = cpk.open_first()?.content();
    let size = content.len() & 0xFFFFFFFC;
    anyhow::ensure!(size >= 8, "SMP audio payload is too short");
    content.resize(size, 0);

    let decrypted = xxtea::decrypt_raw(
        &content,
        "Vampire.C.J at Softstar Technology (ShangHai) Co., Ltd",
    );

    Ok(decrypted)
}
