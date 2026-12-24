use byteorder::{LittleEndian, ReadBytesExt};
use std::io::Read;

#[derive(thiserror::Error, Debug)]
pub enum FileReadError {
    #[error("Decode Error")]
    StringDecodeError,
}

pub trait ReadExt: Read {
    fn skip(&mut self, size: usize) -> std::io::Result<()> {
        let mut buf = vec![0u8; size];
        self.read_exact(&mut buf)?;
        Ok(())
    }

    fn read_u64_le(&mut self) -> std::io::Result<u64> {
        self.read_u64::<LittleEndian>()
    }

    fn read_u32_le(&mut self) -> std::io::Result<u32> {
        self.read_u32::<LittleEndian>()
    }

    fn read_u16_le(&mut self) -> std::io::Result<u16> {
        self.read_u16::<LittleEndian>()
    }

    fn read_u8_vec(&mut self, size: usize) -> std::io::Result<Vec<u8>> {
        let mut buf = vec![0u8; size];
        self.read_exact(&mut buf.as_mut_slice())?;
        Ok(buf)
    }

    fn read_dw_vec(&mut self, count: usize) -> std::io::Result<Vec<u32>> {
        let mut buf = vec![0u32; count];
        self.read_u32_into::<LittleEndian>(&mut buf)?;
        Ok(buf)
    }

    fn read_w_vec(&mut self, count: usize) -> std::io::Result<Vec<u16>> {
        let mut buf = vec![0u16; count];
        self.read_u16_into::<LittleEndian>(&mut buf)?;
        Ok(buf)
    }

    fn read_f32_vec(&mut self, count: usize) -> std::io::Result<Vec<f32>> {
        let mut buf = vec![0f32; count];
        self.read_f32_into::<LittleEndian>(&mut buf)?;
        Ok(buf)
    }

    fn read_f32_le(&mut self) -> std::io::Result<f32> {
        self.read_f32::<LittleEndian>()
    }

    fn read_gbk_string(&mut self, size: usize) -> anyhow::Result<String> {
        let name = self.read_u8_vec(size)?;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let (cow, had_errors) = encoding_rs::GBK.decode_without_bom_handling(&name[..end]);
        Ok(if had_errors {
            cow.replace('\u{FFFD}', "")
        } else {
            cow.into_owned()
        })
    }

    fn read_string(&mut self, size: usize) -> anyhow::Result<String> {
        let name = self.read_u8_vec(size)?;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let (cow, had_errors) = encoding_rs::UTF_8.decode_without_bom_handling(&name[..end]);
        Ok(if had_errors {
            cow.replace('\u{FFFD}', "")
        } else {
            cow.into_owned()
        })
    }
}

impl<T: Read + ?Sized> ReadExt for T {}
