use binrw::BinRead;

/// Packed `<block>_fog` sidecar. Mode values are D3DFOGMODE.
#[derive(BinRead, Debug)]
#[br(little)]
pub struct FieldFog {
    #[br(map = |value: u8| value != 0)]
    pub enabled: bool,
    pub argb: u32,
    pub mode: u32,
    pub start: f32,
    pub end: f32,
    pub density: f32,
}
