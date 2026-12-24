use std::io;

use image::{ImageFormat, RgbaImage};

use super::effect_playback::PlaybackError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuadDestinationBlend {
    One,
    InverseSourceAlpha,
}

/// Native single-pass texture*diffuse RGBA, with SRCALPHA as the source
/// factor for both RGB and alpha. All four disable lighting, alpha testing,
/// depth writes and culling. Unspecified fog/sampler states remain inherited;
/// inherited fog uses the scene's linear color/range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuadMaterial {
    pub resource_name: &'static str,
    pub destination_blend: QuadDestinationBlend,
    /// None means inherited, not an unconditional enabled depth test.
    pub depth_test: Option<bool>,
}

impl QuadMaterial {
    pub fn from_slot(slot: usize) -> Result<Self, PlaybackError> {
        let resource_name = match slot {
            0 => "gfxscript\\AdditiveBlendNoZ.gbf",
            1 => "gfxscript\\AlphaBlendNoZ.gbf",
            2 => "gfxscript\\AdditiveBlend.gbf",
            3 => "gfxscript\\AlphaBlend.gbf",
            _ => return Err(PlaybackError::InvalidParameters),
        };
        Ok(Self {
            resource_name,
            destination_blend: if slot % 2 == 0 {
                QuadDestinationBlend::One
            } else {
                QuadDestinationBlend::InverseSourceAlpha
            },
            depth_test: if slot < 2 { Some(false) } else { None },
        })
    }
}

#[cfg(not(vita))]
#[derive(Clone, Copy)]
pub struct QuadRenderContext {
    pub depth_test: bool,
    pub fog_enabled: bool,
    pub sampler: radiance::rendering::SamplerDef,
}

#[cfg(not(vita))]
impl QuadRenderContext {
    /// Ordinary frame state after original BeginScene applies default.gbf.
    /// Mip filtering is NOT reset there; the caller must carry its current mode.
    /// Caller-owned effect contexts must supply their actual state instead.
    pub fn frame_baseline(mipmap_mode: radiance::rendering::MipmapMode) -> Self {
        Self {
            depth_test: true,
            fog_enabled: false,
            sampler: radiance::rendering::SamplerDef {
                mipmap_mode,
                anisotropy: false,
                ..radiance::rendering::SamplerDef::DEFAULT
            },
        }
    }
}

#[cfg(not(vita))]
impl QuadMaterial {
    /// Builds the dedicated GPU material, not a queued draw or a renderer.
    /// The caller must supply a straight-alpha texture and inherited state.
    pub fn bind(
        self,
        texture: std::sync::Arc<radiance::rendering::TextureDef>,
        context: QuadRenderContext,
    ) -> Result<radiance::rendering::MaterialDef, PlaybackError> {
        use radiance::rendering::{BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams};
        Ok(
            MaterialDef::builder(&crate::openpal3::presentation::PAL3_QUAD_PROGRAM)
                .debug_name(self.resource_name)
                .textures_with_samplers(vec![texture], vec![context.sampler])
                .blend(match self.destination_blend {
                    QuadDestinationBlend::One => BlendMode::Additive,
                    QuadDestinationBlend::InverseSourceAlpha => BlendMode::AlphaBlend,
                })
                .depth(if self.depth_test.unwrap_or(context.depth_test) {
                    DepthMode::TestOnly
                } else {
                    DepthMode::Disabled
                })
                .cull(CullMode::None)
                .params(MaterialParams {
                    fog_exempt: !context.fog_enabled,
                    ..MaterialParams::default()
                })
                .build(),
        )
    }
}

/// Selected encoded resource, before GPU upload or texture-store conversion.
/// DDS is preferred over the authored TGA/JPG/BMP fallback. Decoding preserves
/// straight alpha; the native effects do not premultiply.
pub struct QuadTexture {
    pub resource_name: String,
    bytes: Vec<u8>,
    format: ImageFormat,
}

impl QuadTexture {
    pub fn load(name: &str, mut load: impl FnMut(&str) -> io::Result<Vec<u8>>) -> io::Result<Self> {
        if name.is_empty() || name.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid quad texture name",
            ));
        }
        let dot = name.rfind('.').ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "quad texture has no extension")
        })?;
        let preferred = format!("{}.dds", &name[..dot]);
        match load(&preferred) {
            Ok(bytes) => Ok(Self {
                resource_name: preferred,
                bytes,
                format: ImageFormat::Dds,
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let extension = &name[dot + 1..];
                let format = if extension.eq_ignore_ascii_case("tga") {
                    ImageFormat::Tga
                } else if extension.eq_ignore_ascii_case("jpg") {
                    ImageFormat::Jpeg
                } else if extension.eq_ignore_ascii_case("bmp") {
                    ImageFormat::Bmp
                } else {
                    return Err(error);
                };
                let bytes = load(name)?;
                Ok(Self {
                    resource_name: name.to_owned(),
                    bytes,
                    format,
                })
            }
            Err(error) => Err(error),
        }
    }

    pub fn decode(&self) -> io::Result<RgbaImage> {
        if self.format == ImageFormat::Tga {
            // Native TGA upload is bottom-up regardless of the file's Y origin.
            if self.bytes.len() < 18
                || self.bytes[2] != 2
                || !matches!(self.bytes[16], 24 | 32)
                || self.bytes[17] & 0x10 != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported quad TGA layout",
                ));
            }
        }
        let mut image = if self.format == ImageFormat::Jpeg {
            if let Some(decoded) = jpeg_box::decode_baseline_ycbcr_box(&self.bytes) {
                decoded
            } else {
                image::load_from_memory_with_format(&self.bytes, self.format)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
                    .to_rgba8()
            }
        } else {
            image::load_from_memory_with_format(&self.bytes, self.format)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
                .to_rgba8()
        };
        if self.format == ImageFormat::Tga {
            // gbImage2D removes premultiplication with integer truncation,
            // retaining hidden RGB at alpha zero and saturating each channel.
            for pixel in image.pixels_mut() {
                let alpha = pixel[3];
                if alpha != 0 && alpha != 255 {
                    for channel in &mut pixel.0[..3] {
                        *channel = (u16::from(*channel) * 255 / u16::from(alpha)).min(255) as u8;
                    }
                }
            }
        }
        if self.format != ImageFormat::Dds {
            image::imageops::flip_vertical_in_place(&mut image);
        }
        Ok(image)
    }
}

/// Preloaded native resource. Decode failures never enter the texture store;
/// the private texture can only contain the verified straight-alpha pixels.
#[cfg(not(vita))]
pub struct QuadTextureResource {
    pub(super) authored_name: String,
    pub(super) texture: std::sync::Arc<radiance::rendering::TextureDef>,
}

#[cfg(not(vita))]
impl QuadTextureResource {
    pub fn load(vfs: &mini_fs::MiniFs, authored_name: &str) -> io::Result<Self> {
        use common::store_ext::StoreExt2;

        Self::load_with(authored_name, |path| vfs.read_to_end(path))
    }

    pub(super) fn load_with(
        authored_name: &str,
        mut read: impl FnMut(&str) -> io::Result<Vec<u8>>,
    ) -> io::Result<Self> {
        let path = |name: &str| format!("/basedata/basedata/{}", name.replace('\\', "/"));
        let selected = QuadTexture::load(authored_name, |name| read(&path(name)))?;
        let image = selected.decode()?;
        let texture = radiance::rendering::TextureStore::get_or_update_straight(
            &format!("pal3::quad::{}", path(&selected.resource_name)),
            || Some(image),
        );
        Ok(Self {
            authored_name: authored_name.to_owned(),
            texture,
        })
    }
}

/// Clean-room baseline 8-bit YCbCr JPEG decoder with nearest-neighbor (box)
/// chroma upsampling. `gbengine.dll` decodes `.jpg` textures through `ijl15.dll`
/// using the default `IJL_BOX_FILTER` (`upsampling_type = 0`), whereas standard
/// portable decoders apply fancy triangle chroma upsampling that bleeds up to
/// 30/255 across 16-pixel MCU boundaries on 4:2:0 particle sheets.
mod jpeg_box {
    use image::RgbaImage;

    const ZIGZAG: [usize; 64] = [
        0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
        20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
        58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
    ];

    #[derive(Clone)]
    struct HuffTable {
        counts: [u8; 16],
        symbols: Vec<u8>,
        max_code: [i32; 16],
        val_offset: [i32; 16],
    }

    impl HuffTable {
        fn build(counts: [u8; 16], symbols: Vec<u8>) -> Option<Self> {
            let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
            if total != symbols.len() {
                return None;
            }
            let mut max_code = [-1i32; 16];
            let mut val_offset = [0i32; 16];
            let mut code: i32 = 0;
            let mut idx: i32 = 0;
            for bits in 0..16 {
                let count = i32::from(counts[bits]);
                if count > 0 {
                    val_offset[bits] = idx - code;
                    idx += count;
                    code += count;
                    max_code[bits] = code - 1;
                }
                code <<= 1;
            }
            Some(Self {
                counts,
                symbols,
                max_code,
                val_offset,
            })
        }
    }

    struct BitReader<'a> {
        data: &'a [u8],
        pos: usize,
        buf: u32,
        bits: u8,
    }

    impl<'a> BitReader<'a> {
        fn new(data: &'a [u8], pos: usize) -> Self {
            Self {
                data,
                pos,
                buf: 0,
                bits: 0,
            }
        }

        fn next_byte(&mut self) -> Option<u8> {
            let b = *self.data.get(self.pos)?;
            self.pos += 1;
            if b == 0xff {
                let next = *self.data.get(self.pos)?;
                if next == 0x00 {
                    self.pos += 1;
                    Some(0xff)
                } else {
                    // Unread marker byte pair; caller will handle restart or stop.
                    self.pos -= 1;
                    None
                }
            } else {
                Some(b)
            }
        }

        fn read_bit(&mut self) -> Option<u32> {
            if self.bits == 0 {
                let b = self.next_byte()?;
                self.buf = u32::from(b);
                self.bits = 8;
            }
            self.bits -= 1;
            Some((self.buf >> self.bits) & 1)
        }

        fn read_bits(&mut self, n: u8) -> Option<u32> {
            let mut val = 0u32;
            for _ in 0..n {
                val = (val << 1) | self.read_bit()?;
            }
            Some(val)
        }

        fn decode_huff(&mut self, table: &HuffTable) -> Option<u8> {
            let mut code: i32 = 0;
            for bits in 0..16 {
                code = (code << 1) | (self.read_bit()? as i32);
                if table.counts[bits] > 0 && code <= table.max_code[bits] {
                    let sym_idx = (code + table.val_offset[bits]) as usize;
                    return table.symbols.get(sym_idx).copied();
                }
            }
            None
        }

        fn consume_restart(&mut self, expected_rst: u8) -> Option<()> {
            self.bits = 0;
            self.buf = 0;
            while *self.data.get(self.pos)? == 0xff {
                let next = *self.data.get(self.pos + 1)?;
                if next == 0xff {
                    self.pos += 1;
                    continue;
                }
                if next == 0xd0 + (expected_rst & 7) {
                    self.pos += 2;
                    return Some(());
                }
                return None;
            }
            None
        }
    }

    fn extend(val: u32, nbits: u8) -> i32 {
        if nbits == 0 {
            return 0;
        }
        let vt = 1u32 << (nbits - 1);
        if val < vt {
            (val as i32) - ((1i32 << nbits) - 1)
        } else {
            val as i32
        }
    }

    fn decode_block(
        reader: &mut BitReader<'_>,
        dc_table: &HuffTable,
        ac_table: &HuffTable,
        qtable: &[u8; 64],
        dc_pred: &mut i32,
        cos_table: &[[f64; 8]; 8],
    ) -> Option<[f64; 64]> {
        let mut coeffs = [0.0f64; 64];

        let dc_len = reader.decode_huff(dc_table)?;
        if dc_len > 15 {
            return None;
        }
        let dc_diff = if dc_len == 0 {
            0
        } else {
            extend(reader.read_bits(dc_len)?, dc_len)
        };
        *dc_pred += dc_diff;
        coeffs[0] = f64::from(*dc_pred) * f64::from(qtable[0]);

        let mut k = 1usize;
        while k < 64 {
            let sym = reader.decode_huff(ac_table)?;
            if sym == 0x00 {
                break;
            }
            let run = usize::from(sym >> 4);
            let size = sym & 0x0f;
            if sym == 0xf0 {
                k += 16;
                continue;
            }
            k += run;
            if k >= 64 || size > 15 {
                return None;
            }
            let val = extend(reader.read_bits(size)?, size);
            coeffs[ZIGZAG[k]] = f64::from(val) * f64::from(qtable[k]);
            k += 1;
        }

        // Separable 8x8 2D IDCT.
        let mut temp = [0.0f64; 64];
        for row in 0..8 {
            let base = row * 8;
            for x in 0..8 {
                let mut sum = 0.0;
                for u in 0..8 {
                    sum += coeffs[base + u] * cos_table[x][u];
                }
                temp[base + x] = sum;
            }
        }
        let mut out = [0.0f64; 64];
        for col in 0..8 {
            for y in 0..8 {
                let mut sum = 0.0;
                for v in 0..8 {
                    sum += temp[v * 8 + col] * cos_table[y][v];
                }
                out[y * 8 + col] = (sum * 0.25 + 128.0).clamp(0.0, 255.0);
            }
        }
        Some(out)
    }

    fn build_idct_cos_table() -> [[f64; 8]; 8] {
        let mut table = [[0.0f64; 8]; 8];
        let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        for x in 0..8 {
            for u in 0..8 {
                let alpha = if u == 0 { inv_sqrt2 } else { 1.0 };
                let angle = (2 * x + 1) as f64 * (u as f64) * std::f64::consts::PI / 16.0;
                table[x][u] = alpha * angle.cos();
            }
        }
        table
    }

    #[derive(Clone, Copy)]
    struct Component {
        id: u8,
        h_samp: usize,
        v_samp: usize,
        qt_id: usize,
        dc_id: usize,
        ac_id: usize,
    }

    pub(super) fn decode_baseline_ycbcr_box(bytes: &[u8]) -> Option<RgbaImage> {
        if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
            return None;
        }
        let mut pos = 2usize;
        let mut qtables: [Option<[u8; 64]>; 4] = [None; 4];
        let mut dc_tables: [Option<HuffTable>; 4] = [None, None, None, None];
        let mut ac_tables: [Option<HuffTable>; 4] = [None, None, None, None];
        let mut restart_interval: usize = 0;
        let mut width: usize = 0;
        let mut height: usize = 0;
        let mut components: Option<[Component; 3]> = None;

        while pos + 1 < bytes.len() {
            if bytes[pos] != 0xff {
                return None;
            }
            while pos < bytes.len() && bytes[pos] == 0xff {
                pos += 1;
            }
            let marker = *bytes.get(pos)?;
            pos += 1;
            if marker == 0xd9 {
                return None;
            }
            if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
                continue;
            }
            let seg_len = usize::from(u16::from_be_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]));
            if seg_len < 2 || pos + seg_len > bytes.len() {
                return None;
            }
            let seg = &bytes[pos + 2..pos + seg_len];
            pos += seg_len;

            match marker {
                0xdb => {
                    let mut i = 0;
                    while i < seg.len() {
                        let pq_tq = seg[i];
                        let pq = pq_tq >> 4;
                        let tq = usize::from(pq_tq & 0x0f);
                        if pq != 0 || tq >= 4 || i + 1 + 64 > seg.len() {
                            return None;
                        }
                        let mut qt = [0u8; 64];
                        qt.copy_from_slice(&seg[i + 1..i + 65]);
                        qtables[tq] = Some(qt);
                        i += 65;
                    }
                }
                0xc0 => {
                    if seg.len() != 6 + 3 * 3 || seg[0] != 8 || seg[5] != 3 {
                        return None;
                    }
                    height = usize::from(u16::from_be_bytes([seg[1], seg[2]]));
                    width = usize::from(u16::from_be_bytes([seg[3], seg[4]]));
                    if width == 0 || height == 0 {
                        return None;
                    }
                    let mut comps = [Component {
                        id: 0,
                        h_samp: 1,
                        v_samp: 1,
                        qt_id: 0,
                        dc_id: 0,
                        ac_id: 0,
                    }; 3];
                    for (idx, comp) in comps.iter_mut().enumerate() {
                        let base = 6 + idx * 3;
                        let h = usize::from(seg[base + 1] >> 4);
                        let v = usize::from(seg[base + 1] & 0x0f);
                        let qt = usize::from(seg[base + 2]);
                        if !(1..=2).contains(&h) || !(1..=2).contains(&v) || qt >= 4 {
                            return None;
                        }
                        comp.id = seg[base];
                        comp.h_samp = h;
                        comp.v_samp = v;
                        comp.qt_id = qt;
                    }
                    // Reject RGB-tagged component IDs ('R','G','B'); fall back to portable decoder.
                    if comps[0].id == b'R' && comps[1].id == b'G' && comps[2].id == b'B' {
                        return None;
                    }
                    // Support 4:4:4, 4:2:2, 4:4:0, and 4:2:0 (unit chroma sampling).
                    if comps[1].h_samp != 1
                        || comps[1].v_samp != 1
                        || comps[2].h_samp != 1
                        || comps[2].v_samp != 1
                    {
                        return None;
                    }
                    components = Some(comps);
                }
                0xee => {
                    // Adobe APP14 with transform == 0 signals RGB rather than YCbCr.
                    if seg.len() >= 12 && &seg[..5] == b"Adobe" && seg[11] == 0 {
                        return None;
                    }
                }
                0xc1..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                    // Progressive / lossless / arithmetic / non-baseline: fall back.
                    return None;
                }
                0xc4 => {
                    let mut i = 0;
                    while i < seg.len() {
                        if i + 17 > seg.len() {
                            return None;
                        }
                        let tc_th = seg[i];
                        let tc = tc_th >> 4;
                        let th = usize::from(tc_th & 0x0f);
                        if tc > 1 || th >= 4 {
                            return None;
                        }
                        let mut counts = [0u8; 16];
                        counts.copy_from_slice(&seg[i + 1..i + 17]);
                        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
                        if i + 17 + total > seg.len() {
                            return None;
                        }
                        let symbols = seg[i + 17..i + 17 + total].to_vec();
                        let table = HuffTable::build(counts, symbols)?;
                        if tc == 0 {
                            dc_tables[th] = Some(table);
                        } else {
                            ac_tables[th] = Some(table);
                        }
                        i += 17 + total;
                    }
                }
                0xdd => {
                    if seg.len() != 2 {
                        return None;
                    }
                    restart_interval = usize::from(u16::from_be_bytes([seg[0], seg[1]]));
                }
                0xda => {
                    let mut comps = components?;
                    if seg.len() != 1 + 3 * 2 + 3 || seg[0] != 3 {
                        return None;
                    }
                    if seg[7] != 0 || seg[8] != 63 || seg[9] != 0 {
                        return None;
                    }
                    for k in 0..3 {
                        let cid = seg[1 + k * 2];
                        let td = usize::from(seg[2 + k * 2] >> 4);
                        let ta = usize::from(seg[2 + k * 2] & 0x0f);
                        if cid != comps[k].id || td >= 4 || ta >= 4 {
                            return None;
                        }
                        comps[k].dc_id = td;
                        comps[k].ac_id = ta;
                    }

                    let h_max = comps[0].h_samp;
                    let v_max = comps[0].v_samp;
                    let mcu_w = 8 * h_max;
                    let mcu_h = 8 * v_max;
                    let mcus_x = (width + mcu_w - 1) / mcu_w;
                    let mcus_y = (height + mcu_h - 1) / mcu_h;

                    let cos_table = build_idct_cos_table();
                    let mut reader = BitReader::new(bytes, pos);
                    let mut dc_pred = [0i32; 3];
                    let mut image = RgbaImage::new(width as u32, height as u32);
                    let mut mcu_index = 0usize;
                    let mut rst_index = 0u8;

                    let y_dc = dc_tables[comps[0].dc_id].as_ref()?;
                    let y_ac = ac_tables[comps[0].ac_id].as_ref()?;
                    let y_qt = qtables[comps[0].qt_id].as_ref()?;
                    let cb_dc = dc_tables[comps[1].dc_id].as_ref()?;
                    let cb_ac = ac_tables[comps[1].ac_id].as_ref()?;
                    let cb_qt = qtables[comps[1].qt_id].as_ref()?;
                    let cr_dc = dc_tables[comps[2].dc_id].as_ref()?;
                    let cr_ac = ac_tables[comps[2].ac_id].as_ref()?;
                    let cr_qt = qtables[comps[2].qt_id].as_ref()?;

                    for my in 0..mcus_y {
                        for mx in 0..mcus_x {
                            if restart_interval > 0
                                && mcu_index > 0
                                && mcu_index % restart_interval == 0
                            {
                                reader.consume_restart(rst_index)?;
                                rst_index = rst_index.wrapping_add(1);
                                dc_pred = [0; 3];
                            }
                            let mut y_blocks = [[0.0f64; 64]; 4];
                            for by in 0..v_max {
                                for bx in 0..h_max {
                                    y_blocks[by * h_max + bx] = decode_block(
                                        &mut reader,
                                        y_dc,
                                        y_ac,
                                        y_qt,
                                        &mut dc_pred[0],
                                        &cos_table,
                                    )?;
                                }
                            }
                            let cb_block = decode_block(
                                &mut reader,
                                cb_dc,
                                cb_ac,
                                cb_qt,
                                &mut dc_pred[1],
                                &cos_table,
                            )?;
                            let cr_block = decode_block(
                                &mut reader,
                                cr_dc,
                                cr_ac,
                                cr_qt,
                                &mut dc_pred[2],
                                &cos_table,
                            )?;

                            let base_x = mx * mcu_w;
                            let base_y = my * mcu_h;
                            let lim_y = (height - base_y).min(mcu_h);
                            let lim_x = (width - base_x).min(mcu_w);
                            for py in 0..lim_y {
                                let by = py >> 3;
                                let sy = py & 7;
                                let cy = py / v_max;
                                for px in 0..lim_x {
                                    let bx = px >> 3;
                                    let sx = px & 7;
                                    let cx = px / h_max;
                                    let y = y_blocks[by * h_max + bx][sy * 8 + sx];
                                    let cb = cb_block[cy * 8 + cx] - 128.0;
                                    let cr = cr_block[cy * 8 + cx] - 128.0;
                                    let r = (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
                                    let g = (y - 0.344136286 * cb - 0.714136286 * cr)
                                        .round()
                                        .clamp(0.0, 255.0)
                                        as u8;
                                    let b = (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
                                    image.put_pixel(
                                        (base_x + px) as u32,
                                        (base_y + py) as u32,
                                        image::Rgba([r, g, b, 255]),
                                    );
                                }
                            }
                            mcu_index += 1;
                        }
                    }
                    return Some(image);
                }
                _ => {}
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn unhex(value: &Value) -> Vec<u8> {
        value
            .as_str()
            .unwrap()
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[cfg(not(vita))]
    #[test]
    fn preloaded_resources_keep_full_paths_straight_pixels_and_retry_decode_failures() {
        use std::sync::Arc;

        let mut tga = vec![0; 18];
        tga[2] = 2;
        tga[12] = 1;
        tga[14] = 1;
        tga[16] = 32;
        tga.extend([10, 20, 30, 128]);
        let mut loaded = Vec::new();
        for folder in ["a", "b"] {
            let name = format!("test\\preloaded-{folder}\\same.tga");
            let path = format!("/basedata/basedata/test/preloaded-{folder}/same");
            let mut requests = Vec::new();
            let error = QuadTextureResource::load_with(&name, |requested| {
                requests.push(requested.to_owned());
                if requested.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(vec![0; 3])
                }
            })
            .err()
            .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(requests, [format!("{path}.dds"), format!("{path}.tga")]);
            requests.clear();
            let resource = QuadTextureResource::load_with(&name, |requested| {
                requests.push(requested.to_owned());
                if requested.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(tga.clone())
                }
            })
            .unwrap();
            assert_eq!(requests, [format!("{path}.dds"), format!("{path}.tga")]);
            assert_eq!(resource.texture.name(), format!("pal3::quad::{path}.tga"));
            resource.texture.with_image(|image| {
                assert_eq!(image.unwrap().as_raw(), &[59, 39, 19, 128]);
            });
            loaded.push(resource);
        }
        assert!(!Arc::ptr_eq(&loaded[0].texture, &loaded[1].texture));
        let mut requests = Vec::new();
        let error = QuadTextureResource::load_with("test\\preloaded-fail.tga", |path| {
            requests.push(path.to_owned());
            Ok(vec![0; 3])
        })
        .err()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(requests, ["/basedata/basedata/test/preloaded-fail.dds"]);
    }

    #[cfg(not(vita))]
    #[test]
    #[ignore = "requires PAL3_QUAD_CONTEXT_ORACLE"]
    fn original_compiled_effects_verify_frame_baseline_inheritance_and_quad_state_restoration() {
        use radiance::rendering::{
            AddressMode, BlendMode, CullMode, DepthMode, FilterMode, MipmapMode, SamplerDef,
            TextureStore,
        };
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_CONTEXT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let texture = TextureStore::get_or_update_straight("test::quad-native-context", || {
            Some(RgbaImage::from_pixel(1, 1, image::Rgba([120, 80, 40, 64])))
        });
        let mut passes = 0;
        for case in native["cases"].as_array().unwrap() {
            let before = &case["before"];
            let mipmap_mode = match before["sampler"]["7"].as_u64().unwrap() {
                0 => MipmapMode::Disabled,
                1 => MipmapMode::Nearest,
                2 => MipmapMode::Linear,
                value => panic!("unsupported native mip control {value}"),
            };
            let context = if case["frame"] == true {
                QuadRenderContext::frame_baseline(mipmap_mode)
            } else {
                QuadRenderContext {
                    depth_test: before["render"]["7"] != 0,
                    fog_enabled: before["render"]["28"] != 0,
                    sampler: SamplerDef {
                        min_filter: FilterMode::Nearest,
                        mag_filter: FilterMode::Nearest,
                        address_u: AddressMode::Mirror,
                        address_v: AddressMode::Clamp,
                        mipmap_mode,
                        anisotropy: false,
                        ..SamplerDef::DEFAULT
                    },
                }
            };
            assert_eq!(case["baseline"]["sampler"]["7"], before["sampler"]["7"]);
            assert_eq!(case["water"]["sampler"]["7"], 1);
            for (slot, quad) in case["quads"].as_array().unwrap().iter().enumerate() {
                assert_eq!(quad["after"], case["baseline"]);
                let during = &quad["during"];
                let bound = QuadMaterial::from_slot(slot)
                    .unwrap()
                    .bind(texture.clone(), context);
                if during["render"]["28"] != 0 {
                    assert!(matches!(bound, Err(PlaybackError::UnsupportedKind)));
                } else {
                    let bound = bound.unwrap();
                    assert_eq!(during["render"]["137"], 0);
                    assert_eq!(during["render"]["15"], 0);
                    assert_eq!(during["render"]["27"], 1);
                    assert_eq!(during["render"]["19"], 5);
                    assert_eq!(during["render"]["23"], 2);
                    assert_eq!(during["render"]["14"], 0);
                    assert_eq!(during["render"]["22"], 1);
                    assert_eq!(bound.cull(), CullMode::None);
                    assert_eq!(
                        bound.depth(),
                        if during["render"]["7"] == 0 {
                            DepthMode::Disabled
                        } else {
                            DepthMode::TestOnly
                        }
                    );
                    assert_eq!(
                        bound.blend(),
                        match during["render"]["20"].as_u64().unwrap() {
                            2 => BlendMode::Additive,
                            6 => BlendMode::AlphaBlend,
                            value => panic!("unsupported native destination blend {value}"),
                        }
                    );
                    let sampler = bound.samplers()[0];
                    for (state, filter) in [("5", sampler.mag_filter), ("6", sampler.min_filter)] {
                        assert_eq!(
                            during["sampler"][state],
                            match filter {
                                FilterMode::Nearest => 1,
                                FilterMode::Linear => 2,
                            }
                        );
                    }
                    for (state, address) in [
                        ("1", sampler.address_u),
                        ("2", sampler.address_v),
                        ("3", sampler.address_w),
                    ] {
                        assert_eq!(
                            during["sampler"][state],
                            match address {
                                AddressMode::Repeat => 1,
                                AddressMode::Mirror => 2,
                                AddressMode::Clamp => 3,
                                AddressMode::Border => 4,
                            }
                        );
                    }
                    assert_eq!(
                        during["sampler"]["7"],
                        match sampler.mipmap_mode {
                            MipmapMode::Disabled => 0,
                            MipmapMode::Nearest => 1,
                            MipmapMode::Linear => 2,
                        }
                    );
                    assert!(!sampler.uses_anisotropy());
                }
                passes += 1;
            }
        }
        assert!(passes > 0);
    }

    #[cfg(not(vita))]
    #[test]
    fn gpu_binding_preserves_inherited_depth_sampler_and_fog() {
        use radiance::rendering::{
            BlendMode, CullMode, DepthMode, MipmapMode, SamplerDef, TextureStore,
        };
        let texture = TextureStore::get_or_update_straight("test::quad-material-context", || {
            Some(RgbaImage::from_pixel(1, 1, image::Rgba([120, 80, 40, 64])))
        });
        let sampler = SamplerDef {
            mipmap_mode: MipmapMode::Disabled,
            anisotropy: false,
            ..SamplerDef::DEFAULT
        };
        for slot in 0..4 {
            for depth_test in [false, true] {
                let material = QuadMaterial::from_slot(slot).unwrap();
                let bound = material
                    .bind(
                        texture.clone(),
                        QuadRenderContext {
                            depth_test,
                            fog_enabled: false,
                            sampler,
                        },
                    )
                    .unwrap();
                assert_eq!(
                    bound.program(),
                    &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
                );
                assert_eq!(bound.cull(), CullMode::None);
                assert_eq!(
                    bound.blend(),
                    if slot % 2 == 0 {
                        BlendMode::Additive
                    } else {
                        BlendMode::AlphaBlend
                    }
                );
                assert_eq!(
                    bound.depth(),
                    if slot >= 2 && depth_test {
                        DepthMode::TestOnly
                    } else {
                        DepthMode::Disabled
                    }
                );
                assert_eq!(bound.samplers(), &[sampler]);
                assert!(bound.params().fog_exempt);
                assert!(std::sync::Arc::ptr_eq(&bound.textures()[0], &texture));
                assert!(
                    !material
                        .bind(
                            texture.clone(),
                            QuadRenderContext {
                                depth_test,
                                fog_enabled: true,
                                sampler,
                            }
                        )
                        .unwrap()
                        .params()
                        .fog_exempt
                );
            }
        }
    }

    #[test]
    fn texture_selection_prefers_dds_without_hiding_decode_or_io_failures() {
        let mut requests = Vec::new();
        let texture = QuadTexture::load("effect\\native.TGA", |name| {
            requests.push(name.to_owned());
            Ok(vec![1, 2, 3])
        })
        .unwrap();
        assert_eq!(requests, ["effect\\native.dds"]);
        assert_eq!(
            texture.decode().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(requests.len(), 1);
        let mut calls = 0;
        assert_eq!(
            QuadTexture::load("effect\\native.tga", |_| {
                calls += 1;
                Err(io::ErrorKind::PermissionDenied.into())
            })
            .err()
            .unwrap()
            .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn tga_fallback_unpremultiplies_with_truncation_and_keeps_native_bottom_up_rows() {
        for descriptor in [0, 0x20] {
            let mut bytes = vec![0; 18];
            bytes[2] = 2;
            bytes[12] = 1;
            bytes[14] = 4;
            bytes[16] = 32;
            bytes[17] = descriptor;
            bytes.extend([80, 20, 10, 64, 60, 50, 40, 128, 23, 17, 11, 0, 1, 2, 3, 255]);
            let mut requests = Vec::new();
            let texture = QuadTexture::load("effect\\native.tga", |name| {
                requests.push(name.to_owned());
                if name.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(bytes.clone())
                }
            })
            .unwrap();
            assert_eq!(requests, ["effect\\native.dds", "effect\\native.tga"]);
            let mut rows = [
                [39, 79, 255, 64],
                [79, 99, 119, 128],
                [11, 17, 23, 0],
                [3, 2, 1, 255],
            ];
            if descriptor != 0 {
                rows.reverse();
            }
            let expected: Vec<u8> = rows.into_iter().flatten().collect();
            assert_eq!(texture.decode().unwrap().into_raw(), expected);
        }
    }

    #[test]
    fn jpg_fallback_keeps_opaque_bottom_up_rows_and_does_not_hide_decode_failures() {
        use image::{Rgb, RgbImage, codecs::jpeg::JpegEncoder};

        let source = RgbImage::from_fn(8, 16, |_, y| {
            if y < 8 {
                Rgb([240, 16, 16])
            } else {
                Rgb([16, 16, 240])
            }
        });
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, 100)
            .encode_image(&source)
            .unwrap();
        let mut requests = Vec::new();
        let texture = QuadTexture::load("effect\\native.JPG", |name| {
            requests.push(name.to_owned());
            if name.ends_with(".dds") {
                Err(io::ErrorKind::NotFound.into())
            } else {
                Ok(bytes.clone())
            }
        })
        .unwrap();
        assert_eq!(requests, ["effect\\native.dds", "effect\\native.JPG"]);
        let image = texture.decode().unwrap();
        assert_eq!(image.dimensions(), (8, 16));
        let bottom = image.get_pixel(4, 0).0;
        let top = image.get_pixel(4, 15).0;
        assert!(bottom[2] > 230 && bottom[0] < 25);
        assert!(top[0] > 230 && top[2] < 25);
        assert!(image.pixels().all(|pixel| pixel[3] == 255));

        for preferred_present in [false, true] {
            let mut requests = Vec::new();
            let corrupt = QuadTexture::load("effect\\native.jpg", |name| {
                requests.push(name.to_owned());
                if name.ends_with(".dds") && !preferred_present {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(vec![0; 3])
                }
            })
            .unwrap();
            let expected = if preferred_present {
                vec!["effect\\native.dds"]
            } else {
                vec!["effect\\native.dds", "effect\\native.jpg"]
            };
            assert_eq!(requests, expected);
            assert_eq!(
                corrupt.decode().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_TEXTURE_ORACLE"]
    fn original_particle_texture_selection_orientation_and_jpeg_decoder_error_are_bounded() {
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_TEXTURE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let cases = native["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut requests = Vec::new();
            let texture = QuadTexture::load(name, |requested| {
                requests.push(requested.to_owned());
                case["files"]
                    .get(requested)
                    .map(unhex)
                    .ok_or_else(|| io::ErrorKind::NotFound.into())
            })
            .unwrap();
            assert_eq!(serde_json::json!(requests), case["requests"], "{name}");
            let upload = &case["uploads"][0];
            let image = texture.decode().unwrap();
            if upload["kind"] == "dds" {
                assert_eq!(texture.bytes, unhex(&upload["bytes"]), "{name}");
                continue;
            }
            assert_eq!(image.width() as u64, upload["width"], "{name}");
            assert_eq!(image.height() as u64, upload["height"], "{name}");
            assert_eq!(upload["bpp"], 24);
            assert!(image.pixels().all(|pixel| pixel[3] == 255));
            let expected = unhex(&upload["bytes"]);
            let errors: Vec<_> = image
                .pixels()
                .zip(expected.chunks_exact(3))
                .flat_map(|(actual, bgr)| {
                    [0, 1, 2].map(move |channel| actual[channel].abs_diff(bgr[2 - channel]))
                })
                .collect();
            let max = errors.iter().copied().max().unwrap();
            let mean =
                errors.iter().map(|&v| u64::from(v)).sum::<u64>() as f64 / errors.len() as f64;
            // With IJL_BOX_FILTER box chroma upsampling, all 28 shipped particle JPGs
            // stay within 2/255 max (fixed-point IDCT/YCbCr rounding vs ijl15.dll).
            assert!(max <= 2 && mean <= 0.7, "{name}: max={max}, mean={mean}");
            eprintln!("{name}: JPEG max={max}, mean={mean:.6}");
        }
    }

    #[test]
    fn jpeg_420_uses_box_chroma_upsampling_without_mcu_bleed() {
        // Minimal 16x8 4:2:0 baseline YCbCr JPEG:
        // Left 8x8 block (x=0..8): pure red-ish chroma (Y=128, Cb=64, Cr=200),
        // Right 8x8 block (x=8..16): pure blue-ish chroma (Y=128, Cb=200, Cr=64).
        // With DC-only blocks (all AC=0) and quant=1, box upsampling keeps x=7
        // identical to x=0..6 and x=8 identical to x=9..15, whereas fancy triangle
        // upsampling bleeds chroma across the x=7|8 boundary by >15 levels.
        let mut jpg = Vec::new();
        // SOI
        jpg.extend_from_slice(&[0xff, 0xd8]);
        // DQT table 0: all 1s
        jpg.extend_from_slice(&[0xff, 0xdb, 0x00, 0x43, 0x00]);
        jpg.extend_from_slice(&[1u8; 64]);
        // SOF0: 8-bit, height=8, width=16, 3 comps: Y(2x2), Cb(1x1), Cr(1x1)
        jpg.extend_from_slice(&[
            0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x08, 0x00, 0x10, 0x03, 0x01, 0x22, 0x00, 0x02,
            0x11, 0x00, 0x03, 0x11, 0x00,
        ]);
        // DHT DC table 0: symbol 0 (code 0, 1 bit), symbol 10 (code 10, 2 bits)
        jpg.extend_from_slice(&[
            0xff, 0xc4, 0x00, 0x15, 0x00, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00,
            0x0a,
        ]);
        // DHT AC table 0: symbol 0x00 (EOB, code 0, 1 bit), symbol 0x0a (run=0,size=10, code 10, 2 bits)
        jpg.extend_from_slice(&[
            0xff, 0xc4, 0x00, 0x15, 0x10, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00,
            0x0a,
        ]);
        // SOS: 3 components, all using DC=0, AC=0
        jpg.extend_from_slice(&[
            0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x3f, 0x00,
        ]);
        // Bitstream for 1 MCU (4 Y blocks, 1 Cb block, 1 Cr block):
        // All 4 Y blocks: DC=0 (0), EOB (0) -> 8 bits of 0
        // Cb block: DC=0 (0), AC[1] (u=1,v=0, horizontal step!) = -512 (code 10 + 10 bits 0111111111 -> -512), EOB (0)
        // Cr block: DC=0 (0), AC[1] = +512 (code 10 + 10 bits 1000000000 -> +512), EOB (0)
        let mut bits: Vec<u8> = Vec::new();
        for _ in 0..4 {
            bits.extend_from_slice(&[0, 0]);
        }
        // Cb: DC=0, AC[1]=-512 (size 10, val=511 = 01_1111_1111), EOB
        bits.push(0);
        bits.extend_from_slice(&[1, 0]);
        bits.extend_from_slice(&[0, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        bits.push(0);
        // Cr: DC=0, AC[1]=+512 (size 10, val=512 = 10_0000_0000), EOB
        bits.push(0);
        bits.extend_from_slice(&[1, 0]);
        bits.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bits.push(0);
        while bits.len() % 8 != 0 {
            bits.push(1);
        }
        for chunk in bits.chunks_exact(8) {
            let mut byte = 0u8;
            for &b in chunk {
                byte = (byte << 1) | b;
            }
            jpg.push(byte);
            if byte == 0xff {
                jpg.push(0x00);
            }
        }
        // EOI
        jpg.extend_from_slice(&[0xff, 0xd9]);

        let tex = QuadTexture {
            resource_name: "effect\\box_test.jpg".to_owned(),
            bytes: jpg,
            format: ImageFormat::Jpeg,
        };
        let img = tex.decode().unwrap();
        assert_eq!((img.width(), img.height()), (16, 8));
        // Box upsampling replicates each chroma sample across its 2x2 pixel cell:
        // every even/odd column pair (2k, 2k+1) has identical RGB when Y is flat.
        for x_pair in 0..8 {
            let left = img.get_pixel(x_pair * 2, 0);
            let right = img.get_pixel(x_pair * 2 + 1, 0);
            assert_eq!(
                left, right,
                "box upsampling must replicate chroma across pair {x_pair}"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_MATERIAL_ORACLE"]
    fn original_material_mapping_texture_selection_and_tga_pixels_match() {
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_MATERIAL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for (slot, material) in native["materials"].as_array().unwrap().iter().enumerate() {
            let policy = QuadMaterial::from_slot(slot).unwrap();
            assert_eq!(policy.resource_name, material["name"]);
            let states = &material["states"];
            assert_eq!(states["srcblend"], "srcalpha");
            assert_eq!(
                states["destblend"],
                match policy.destination_blend {
                    QuadDestinationBlend::One => "one",
                    QuadDestinationBlend::InverseSourceAlpha => "invsrcalpha",
                }
            );
            assert_eq!(
                policy.depth_test,
                states["zenable"].as_str().map(|value| value == "true")
            );
            for key in ["lighting", "alphatestenable", "zwriteenable"] {
                assert_eq!(states[key], "false");
            }
            assert_eq!(states["cullmode"], "none");
            assert_eq!(states["alphablendenable"], "true");
            assert_eq!(states["fvf"], "xyz|diffuse|tex1");
            for key in ["colorop[0]", "alphaop[0]"] {
                assert_eq!(states[key], "modulate");
            }
            for key in ["colorarg1[0]", "alphaarg1[0]"] {
                assert_eq!(states[key], "texture");
            }
            for key in ["colorarg2[0]", "alphaarg2[0]"] {
                assert_eq!(states[key], "diffuse");
            }
        }
        for case in native["textures"].as_array().unwrap() {
            if case["loaded"] == true {
                continue;
            }
            let mut requests = Vec::new();
            let texture = QuadTexture::load(case["name"].as_str().unwrap(), |name| {
                requests.push(name.to_owned());
                case["files"]
                    .get(name)
                    .map(unhex)
                    .ok_or_else(|| io::ErrorKind::NotFound.into())
            });
            assert_eq!(serde_json::json!(requests), case["requests"]);
            if let Some(upload) = case["uploads"].as_array().unwrap().first() {
                let texture = texture.unwrap();
                if upload["kind"] == "dds" {
                    assert_eq!(texture.bytes, unhex(&upload["bytes"]));
                } else {
                    let mut expected = Vec::new();
                    let bpp = upload["bpp"].as_u64().unwrap() as usize / 8;
                    for pixel in unhex(&upload["bytes"]).chunks_exact(bpp) {
                        expected.extend([
                            pixel[2],
                            pixel[1],
                            pixel[0],
                            if bpp == 4 { pixel[3] } else { 255 },
                        ]);
                    }
                    let image = texture.decode().unwrap();
                    assert_eq!(image.width() as u64, upload["width"]);
                    assert_eq!(image.height() as u64, upload["height"]);
                    assert_eq!(image.into_raw(), expected);
                }
            } else {
                assert!(texture.is_err());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH, PAL3_QUAD_GEOMETRY_ORACLE and PAL3_QUAD_MATERIAL_ORACLE"]
    fn original_quad_dds_resources_and_tga_decoder_pixels_match() {
        use mini_fs::StoreExt;
        use std::{collections::BTreeSet, io::Read};
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_GEOMETRY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let materials: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_MATERIAL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let read = |name: &str| -> io::Result<Vec<u8>> {
            let path = format!("/basedata/basedata/{}", name.replace('\\', "/"));
            let mut bytes = Vec::new();
            vfs.open(path)?.read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let names: BTreeSet<_> = native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|case| case["resource_name"].as_str().unwrap())
            .collect();
        assert!(!names.is_empty());
        let resources = materials["shipped_textures"].as_array().unwrap();
        assert_eq!(names.len(), resources.len());
        for name in names {
            let texture =
                QuadTexture::load(name, read).unwrap_or_else(|error| panic!("{name}: {error}"));
            let case = resources.iter().find(|case| case["name"] == name).unwrap();
            assert_eq!(texture.resource_name, case["resource_name"], "{name}");
            assert_eq!(
                format!("{:x}", md5::compute(&texture.bytes)),
                case["encoded_md5"],
                "{name}"
            );
            let image = texture
                .decode()
                .unwrap_or_else(|error| panic!("{}: {error}", texture.resource_name));
            assert!(image.width() > 0 && image.height() > 0);
        }
        let shipped = materials["tga_controls"].as_array().unwrap();
        assert!(!shipped.is_empty());
        for case in shipped {
            let name = case["name"].as_str().unwrap();
            let mut requests = Vec::new();
            let texture = QuadTexture::load(name, |name| {
                requests.push(name.to_owned());
                if name.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    read(name)
                }
            })
            .unwrap();
            assert_eq!(serde_json::json!(requests), case["requests"]);
            assert_eq!(
                format!("{:x}", md5::compute(&texture.bytes)),
                case["encoded_md5"],
                "{name}"
            );
            let image = texture.decode().unwrap();
            assert_eq!(image.width() as u64, case["width"], "{name}");
            assert_eq!(image.height() as u64, case["height"], "{name}");
            assert_eq!(
                format!("{:x}", md5::compute(image.as_raw())),
                case["rgba_md5"],
                "{name}"
            );
        }
    }
}
