//! RFC 6386 VP8 keyframe structural & bool-stream validator.
//!
//! Used by tile image validation when ingesting WebP tiles without relying solely
//! on container headers or Partition-0 magic/header flags.

const VP8_KF_YMODE_PROBS: [u8; 4] = [145, 156, 163, 128];
const VP8_KF_UV_MODE_PROBS: [u8; 3] = [142, 114, 183];

// Positive child offset is `child_idx`; negative leaf encodes `-(sym + 1)`.
// Symbols for Y mode: 0=DC_PRED, 1=V_PRED, 2=H_PRED, 3=TM_PRED, 4=B_PRED (RFC 6386 §11.2).
const VP8_KF_YMODE_TREE: [i8; 8] = [-5, 2, 4, 6, -1, -2, -3, -4];
// Symbols for UV mode: 0=DC_PRED, 1=V_PRED, 2=H_PRED, 3=TM_PRED.
const VP8_UV_MODE_TREE: [i8; 6] = [-1, 2, -2, 4, -3, -4];
// Symbols for B mode (0..10): DC, TM, VE, HE, LD, RD, VR, VL, HD, HU.
const VP8_BMODE_TREE: [i8; 18] = [
    -1, 2, -2, 4, -3, 6, 8, 12, -4, 10, -6, -7, -5, 14, -8, 16, -9, -10,
];
// Symbols for DCT coeff tokens (0..12):
// 0=EOB, 1=0, 2=1, 3=2, 4=3, 5=4, 6=CAT1, 7=CAT2, 8=CAT3, 9=CAT4, 10=CAT5, 11=CAT6.
const VP8_COEFF_TREE: [i8; 22] = [
    -1, 2, -2, 4, -3, 6, 8, 12, -4, 10, -5, -6, 14, 16, -7, -8, 18, 20, -9, -10, -11, -12,
];

const VP8_COEFF_BANDS: [usize; 16] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7];

#[inline]
fn map_ymode_to_bmode(ymode: u8) -> usize {
    match ymode {
        0 => 0, // DC -> B_DC_PRED
        1 => 2, // V  -> B_VE_PRED
        2 => 3, // H  -> B_HE_PRED
        _ => 1, // TM -> B_TM_PRED
    }
}

struct Vp8BoolDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    range: u32,
    value: u32,
    bit_count: i32,
    eof_bytes: u8,
}

impl<'a> Vp8BoolDecoder<'a> {
    fn new(data: &'a [u8]) -> Option<Self> {
        if data.is_empty() {
            return None;
        }
        let b0 = u32::from(data[0]);
        let (b1, pos, eof_bytes) = if data.len() >= 2 {
            (u32::from(data[1]), 2, 0)
        } else {
            (0, 1, 1)
        };
        Some(Self {
            data,
            pos,
            range: 255,
            value: (b0 << 8) | b1,
            bit_count: 0,
            eof_bytes,
        })
    }

    #[inline]
    fn read_bool(&mut self, prob: u8) -> Option<u32> {
        if self.eof_bytes > 1 {
            return None;
        }
        let split = 1 + (((self.range - 1) * u32::from(prob)) >> 8);
        let bigsplit = split << 8;
        let bit = if self.value >= bigsplit {
            self.range -= split;
            self.value -= bigsplit;
            1
        } else {
            self.range = split;
            0
        };
        while self.range < 128 {
            self.value <<= 1;
            self.range <<= 1;
            self.bit_count += 1;
            if self.bit_count == 8 {
                self.bit_count = 0;
                if self.pos < self.data.len() {
                    self.value |= u32::from(self.data[self.pos]);
                    self.pos += 1;
                } else {
                    self.eof_bytes = self.eof_bytes.saturating_add(1);
                    if self.eof_bytes > 2 {
                        return None;
                    }
                }
            }
        }
        Some(bit)
    }

    #[inline]
    fn read_bit(&mut self) -> Option<u32> {
        self.read_bool(128)
    }

    #[inline]
    fn read_lit(&mut self, n: u8) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.read_bit()?;
        }
        Some(v)
    }

    fn read_tree(&mut self, tree: &[i8], probs: &[u8]) -> Option<u8> {
        let mut idx: i8 = 0;
        loop {
            let b = self.read_bool(probs[(idx as usize) >> 1])?;
            let next = tree[(idx as usize) + (b as usize)];
            if next <= 0 {
                return Some((-next - 1) as u8);
            }
            idx = next;
        }
    }

    fn read_coeff_token(&mut self, probs: &[u8; 11], start_node: i8) -> Option<u8> {
        let mut idx = start_node;
        loop {
            let b = self.read_bool(probs[(idx as usize) >> 1])?;
            let next = VP8_COEFF_TREE[(idx as usize) + (b as usize)];
            if next <= 0 {
                return Some((-next - 1) as u8);
            }
            idx = next;
        }
    }
}

fn read_coeff_extra_and_sign(dec: &mut Vp8BoolDecoder<'_>, tok: u8) -> Option<bool> {
    match tok {
        0 => Some(false), // EOB
        1 => Some(false), // DCT_0 (no sign bit)
        2..=5 => {
            dec.read_bit()?;
            Some(true)
        }
        6 => {
            dec.read_bool(159)?;
            dec.read_bit()?;
            Some(true)
        }
        7 => {
            for p in [165u8, 145] {
                dec.read_bool(p)?;
            }
            dec.read_bit()?;
            Some(true)
        }
        8 => {
            for p in [173u8, 148, 140] {
                dec.read_bool(p)?;
            }
            dec.read_bit()?;
            Some(true)
        }
        9 => {
            for p in [176u8, 155, 140, 135] {
                dec.read_bool(p)?;
            }
            dec.read_bit()?;
            Some(true)
        }
        10 => {
            for p in [180u8, 157, 141, 134, 130] {
                dec.read_bool(p)?;
            }
            dec.read_bit()?;
            Some(true)
        }
        11 => {
            for p in [254u8, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129] {
                dec.read_bool(p)?;
            }
            dec.read_bit()?;
            Some(true)
        }
        _ => None,
    }
}

fn decode_block_tokens(
    dec: &mut Vp8BoolDecoder<'_>,
    probs: &[[[u8; 11]; 3]; 8],
    first_coeff: usize,
    initial_ctx: usize,
) -> Option<u8> {
    let mut ctx = initial_ctx;
    let mut idx = first_coeff;
    let mut start_node: i8 = 0;
    let mut has_nonzero = 0u8;
    while idx < 16 {
        let band = VP8_COEFF_BANDS[idx];
        let tok = dec.read_coeff_token(&probs[band][ctx], start_node)?;
        if tok == 0 {
            break;
        }
        if tok == 1 {
            ctx = 0;
            start_node = 2; // skip EOB check immediately after zero
        } else {
            read_coeff_extra_and_sign(dec, tok)?;
            has_nonzero = 1;
            ctx = if tok == 2 { 1 } else { 2 };
            start_node = 0;
        }
        idx += 1;
    }
    Some(has_nonzero)
}

#[rustfmt::skip]
const VP8_COEFF_UPDATE_PROBS: [[[[u8; 11]; 3]; 8]; 4] = [
    [
        [[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[176,246,255,255,255,255,255,255,255,255,255],[223,241,252,255,255,255,255,255,255,255,255],[249,253,253,255,255,255,255,255,255,255,255]],
        [[255,244,252,255,255,255,255,255,255,255,255],[234,254,254,255,255,255,255,255,255,255,255],[253,255,255,255,255,255,255,255,255,255,255]],
        [[255,246,254,255,255,255,255,255,255,255,255],[239,253,254,255,255,255,255,255,255,255,255],[254,255,254,255,255,255,255,255,255,255,255]],
        [[255,248,254,255,255,255,255,255,255,255,255],[251,255,254,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,253,254,255,255,255,255,255,255,255,255],[251,254,254,255,255,255,255,255,255,255,255],[254,255,254,255,255,255,255,255,255,255,255]],
        [[255,254,253,255,254,255,255,255,255,255,255],[250,255,254,255,254,255,255,255,255,255,255],[254,255,255,255,255,255,255,255,255,255,255]],
        [[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
    ],
    [
        [[217,255,255,255,255,255,255,255,255,255,255],[225,252,241,253,255,255,254,255,255,255,255],[234,250,241,250,253,255,253,254,255,255,255]],
        [[255,254,255,255,255,255,255,255,255,255,255],[223,254,254,255,255,255,255,255,255,255,255],[238,253,254,254,255,255,255,255,255,255,255]],
        [[255,248,254,255,255,255,255,255,255,255,255],[249,254,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,253,255,255,255,255,255,255,255,255,255],[247,254,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,253,254,255,255,255,255,255,255,255,255],[252,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,254,254,255,255,255,255,255,255,255,255],[253,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,254,253,255,255,255,255,255,255,255,255],[250,255,255,255,255,255,255,255,255,255,255],[254,255,255,255,255,255,255,255,255,255,255]],
        [[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
    ],
    [
        [[186,251,250,255,255,255,255,255,255,255,255],[234,251,244,254,255,255,255,255,255,255,255],[251,251,243,253,254,255,254,255,255,255,255]],
        [[255,253,254,255,255,255,255,255,255,255,255],[236,253,254,255,255,255,255,255,255,255,255],[251,253,253,254,254,255,255,255,255,255,255]],
        [[255,254,254,255,255,255,255,255,255,255,255],[254,254,254,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,254,255,255,255,255,255,255,255,255,255],[254,254,255,255,255,255,255,255,255,255,255],[254,255,255,255,255,255,255,255,255,255,255]],
        [[255,255,255,255,255,255,255,255,255,255,255],[254,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
    ],
    [
        [[248,255,255,255,255,255,255,255,255,255,255],[250,254,252,254,255,255,255,255,255,255,255],[248,254,249,253,255,255,255,255,255,255,255]],
        [[255,253,253,255,255,255,255,255,255,255,255],[246,253,253,255,255,255,255,255,255,255,255],[252,254,251,254,254,255,255,255,255,255,255]],
        [[255,254,252,255,255,255,255,255,255,255,255],[248,254,253,255,255,255,255,255,255,255,255],[253,255,254,254,255,255,255,255,255,255,255]],
        [[255,251,254,255,255,255,255,255,255,255,255],[245,251,254,255,255,255,255,255,255,255,255],[253,253,254,255,255,255,255,255,255,255,255]],
        [[255,251,253,255,255,255,255,255,255,255,255],[252,253,254,255,255,255,255,255,255,255,255],[255,254,255,255,255,255,255,255,255,255,255]],
        [[255,252,255,255,255,255,255,255,255,255,255],[249,255,254,255,255,255,255,255,255,255,255],[255,255,254,255,255,255,255,255,255,255,255]],
        [[255,255,253,255,255,255,255,255,255,255,255],[250,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
        [[255,255,255,255,255,255,255,255,255,255,255],[254,255,255,255,255,255,255,255,255,255,255],[255,255,255,255,255,255,255,255,255,255,255]],
    ],
];

#[rustfmt::skip]
const VP8_DEFAULT_COEFF_PROBS: [[[[u8; 11]; 3]; 8]; 4] = [
    [
        [[128,128,128,128,128,128,128,128,128,128,128],[128,128,128,128,128,128,128,128,128,128,128],[128,128,128,128,128,128,128,128,128,128,128]],
        [[253,136,254,255,228,219,128,128,128,128,128],[189,129,242,255,227,213,255,219,128,128,128],[106,126,227,252,214,209,255,255,128,128,128]],
        [[1,98,248,255,236,226,255,255,128,128,128],[181,133,238,254,221,234,255,154,128,128,128],[78,134,202,247,198,180,255,219,128,128,128]],
        [[1,185,249,255,243,255,128,128,128,128,128],[184,150,247,255,236,224,128,128,128,128,128],[77,110,216,255,236,230,128,128,128,128,128]],
        [[1,101,251,255,241,255,128,128,128,128,128],[170,139,241,252,236,209,255,255,128,128,128],[37,116,196,243,228,255,255,255,128,128,128]],
        [[1,204,254,255,245,255,128,128,128,128,128],[207,160,250,255,238,128,128,128,128,128,128],[102,103,231,255,211,171,128,128,128,128,128]],
        [[1,152,252,255,240,255,128,128,128,128,128],[177,135,243,255,234,225,128,128,128,128,128],[80,129,211,255,194,224,128,128,128,128,128]],
        [[1,1,255,128,128,128,128,128,128,128,128],[246,1,255,128,128,128,128,128,128,128,128],[255,128,128,128,128,128,128,128,128,128,128]],
    ],
    [
        [[198,35,237,223,193,187,162,160,145,155,62],[131,45,198,221,172,176,220,157,252,221,1],[68,47,146,208,149,167,221,162,255,223,128]],
        [[1,149,241,255,221,224,255,255,128,128,128],[184,141,234,253,222,220,255,199,128,128,128],[81,99,181,242,176,190,249,202,255,255,128]],
        [[1,129,232,253,214,197,242,196,255,255,128],[99,121,210,250,201,198,255,202,128,128,128],[23,91,163,242,170,187,247,210,255,255,128]],
        [[1,200,246,255,234,255,128,128,128,128,128],[109,178,241,255,231,245,255,255,128,128,128],[44,130,201,253,205,192,255,255,128,128,128]],
        [[1,132,239,251,219,209,255,165,128,128,128],[94,136,225,251,218,190,255,255,128,128,128],[22,100,174,245,186,161,255,199,128,128,128]],
        [[1,182,249,255,232,235,128,128,128,128,128],[124,143,241,255,227,234,128,128,128,128,128],[35,77,181,251,193,211,255,205,128,128,128]],
        [[1,157,247,255,236,231,255,255,128,128,128],[121,141,235,255,225,227,255,255,128,128,128],[45,99,188,251,195,217,255,224,128,128,128]],
        [[1,1,251,255,213,255,128,128,128,128,128],[203,1,248,255,255,128,128,128,128,128,128],[137,1,177,255,224,255,128,128,128,128,128]],
    ],
    [
        [[253,9,248,251,207,208,255,192,128,128,128],[175,13,224,243,193,185,249,198,255,255,128],[73,17,171,221,161,179,236,167,255,234,128]],
        [[1,95,247,253,212,183,255,255,128,128,128],[239,90,244,250,211,209,255,255,128,128,128],[155,77,195,248,188,195,255,255,128,128,128]],
        [[1,24,239,251,218,219,255,205,128,128,128],[201,51,219,255,196,186,128,128,128,128,128],[69,46,190,239,201,218,255,228,128,128,128]],
        [[1,191,251,255,255,128,128,128,128,128,128],[223,165,249,255,213,255,128,128,128,128,128],[141,124,248,255,255,128,128,128,128,128,128]],
        [[1,16,248,255,255,128,128,128,128,128,128],[190,36,230,255,236,255,128,128,128,128,128],[149,1,255,128,128,128,128,128,128,128,128]],
        [[1,226,255,128,128,128,128,128,128,128,128],[247,192,255,128,128,128,128,128,128,128,128],[240,128,255,128,128,128,128,128,128,128,128]],
        [[1,134,252,255,255,128,128,128,128,128,128],[213,62,250,255,255,128,128,128,128,128,128],[55,93,255,128,128,128,128,128,128,128,128]],
        [[128,128,128,128,128,128,128,128,128,128,128],[128,128,128,128,128,128,128,128,128,128,128],[128,128,128,128,128,128,128,128,128,128,128]],
    ],
    [
        [[202,24,213,235,186,191,220,160,240,175,255],[126,38,182,232,169,184,228,174,255,187,128],[61,46,138,219,151,178,240,170,255,216,128]],
        [[1,112,230,250,199,191,247,159,255,255,128],[166,109,228,252,211,215,255,174,128,128,128],[39,77,162,232,172,180,245,178,255,255,128]],
        [[1,52,220,246,198,199,249,220,255,255,128],[124,74,191,243,183,193,250,221,255,255,128],[24,71,130,219,154,170,243,182,255,255,128]],
        [[1,182,225,249,219,240,255,224,128,128,128],[149,150,226,252,216,205,255,171,128,128,128],[28,108,170,242,183,194,254,223,255,255,128]],
        [[1,81,230,252,204,203,255,192,128,128,128],[123,102,209,247,188,196,255,233,128,128,128],[20,95,153,243,164,173,255,203,128,128,128]],
        [[1,222,248,255,216,213,128,128,128,128,128],[168,175,246,252,235,205,255,255,128,128,128],[47,116,215,255,211,212,255,255,128,128,128]],
        [[1,121,236,253,212,214,255,255,128,128,128],[141,84,213,252,201,202,255,219,128,128,128],[42,80,160,240,162,185,255,205,128,128,128]],
        [[1,1,255,128,128,128,128,128,128,128,128],[244,1,255,128,128,128,128,128,128,128,128],[238,1,255,128,128,128,128,128,128,128,128]],
    ],
];

#[rustfmt::skip]
const VP8_KF_BMODE_PROBS: [[[u8; 9]; 10]; 10] = [
    [
        [231,120,48,89,115,113,120,152,112],[152,179,64,126,170,118,46,70,95],
        [175,69,143,80,85,82,72,155,103],[56,58,10,171,218,189,17,13,152],
        [144,71,10,38,171,213,144,34,26],[114,26,17,163,44,195,21,10,173],
        [121,24,80,195,26,62,44,64,85],[170,46,55,19,136,160,33,206,71],
        [63,20,8,114,114,208,12,9,226],[81,40,11,96,182,84,29,16,36],
    ],
    [
        [134,183,89,137,98,101,106,165,148],[72,187,100,130,157,111,32,75,80],
        [66,102,167,99,74,62,40,234,128],[41,53,9,178,241,141,26,8,107],
        [104,79,12,27,217,255,87,17,7],[74,43,26,146,73,166,49,23,157],
        [65,38,105,160,51,52,31,115,128],[87,68,71,44,114,51,15,186,23],
        [47,41,14,110,182,183,21,17,194],[66,45,25,102,197,189,23,18,22],
    ],
    [
        [88,88,147,150,42,46,45,196,205],[43,97,183,117,85,38,35,179,61],
        [39,53,200,87,26,21,43,232,171],[56,34,51,104,114,102,29,93,77],
        [107,54,32,26,51,1,81,43,31],[39,28,85,171,58,165,90,98,64],
        [34,22,116,206,23,34,43,166,73],[68,25,106,22,64,171,36,225,114],
        [34,19,21,102,132,188,16,76,124],[62,18,78,95,85,57,50,48,51],
    ],
    [
        [193,101,35,159,215,111,89,46,111],[60,148,31,172,219,228,21,18,111],
        [112,113,77,85,179,255,38,120,114],[40,42,1,196,245,209,10,25,109],
        [100,80,8,43,154,1,51,26,71],[61,1,1,107,104,255,25,21,115],
        [81,28,32,191,59,105,69,48,54],[72,56,42,27,127,139,30,192,31],
        [43,24,6,116,133,221,12,7,232],[75,28,9,104,226,128,15,21,29],
    ],
    [
        [125,98,42,88,104,85,117,175,82],[95,84,53,89,128,100,113,101,45],
        [75,79,123,47,51,128,81,171,1],[57,17,5,71,102,57,53,41,49],
        [115,21,2,10,102,255,166,23,6],[38,33,13,121,57,73,26,1,85],
        [41,10,67,138,77,110,90,47,114],[101,29,16,10,85,128,101,196,26],
        [57,18,10,102,102,213,34,20,43],[117,20,15,36,163,128,68,1,26],
    ],
    [
        [138,31,36,171,27,166,38,44,229],[67,87,58,169,82,115,26,59,179],
        [63,59,90,180,59,166,93,73,154],[40,40,21,116,143,209,34,39,175],
        [57,46,22,24,128,1,54,17,37],[47,15,16,183,34,223,49,45,183],
        [46,17,33,183,6,98,15,32,183],[65,32,73,115,28,128,23,128,205],
        [40,3,9,115,51,192,18,6,223],[87,37,9,115,59,77,64,21,47],
    ],
    [
        [104,55,44,218,9,54,53,130,226],[64,90,70,205,40,41,23,26,57],
        [54,57,112,184,5,41,38,166,213],[30,34,26,133,152,116,10,32,134],
        [75,32,12,51,192,255,160,43,51],[39,19,53,221,26,114,32,73,255],
        [31,9,65,234,2,15,1,118,73],[88,31,35,67,102,85,55,186,85],
        [56,21,23,111,59,205,45,37,192],[55,38,70,124,73,102,1,34,98],
    ],
    [
        [102,61,71,37,34,53,31,243,192],[69,60,71,38,73,119,28,222,37],
        [68,45,128,34,1,47,11,245,171],[62,17,19,70,146,85,55,62,70],
        [75,15,9,9,64,255,184,119,16],[37,43,37,154,100,163,85,160,1],
        [63,9,92,136,28,64,32,201,85],[86,6,28,5,64,255,25,248,1],
        [56,8,17,132,137,255,55,116,128],[58,15,20,82,135,57,26,121,40],
    ],
    [
        [164,50,31,137,154,133,25,35,218],[51,103,44,131,131,123,31,6,158],
        [86,40,64,135,148,224,45,183,128],[22,26,17,131,240,154,14,1,209],
        [83,12,13,54,192,255,68,47,28],[45,16,21,91,64,222,7,1,197],
        [56,21,39,155,60,138,23,102,213],[85,26,85,85,128,128,32,146,171],
        [18,11,7,63,144,171,4,4,246],[35,27,10,146,174,171,12,26,128],
    ],
    [
        [190,80,35,99,180,80,126,54,45],[85,126,47,87,176,51,41,20,32],
        [101,75,128,139,118,146,116,128,85],[30,39,1,148,243,230,27,15,171],
        [128,46,12,48,164,128,128,45,34],[78,12,19,169,102,205,28,1,128],
        [114,22,42,163,56,73,64,62,85],[152,32,48,12,128,171,85,192,1],
        [52,18,7,128,154,230,23,4,171],[114,26,17,36,205,128,45,5,21],
    ],
];

#[allow(clippy::needless_range_loop)]
pub(crate) fn validate_vp8_keyframe_dimensions(payload: &[u8]) -> Option<(u32, u32)> {
    let mut dims: Option<(u32, u32)> = None;
    let mut inner = || -> Option<()> {
        if payload.len() <= 10 || (payload[0] & 1) != 0 || payload[3..6] != [0x9D, 0x01, 0x2A] {
            return None;
        }
        let frame_tag =
            u32::from(payload[0]) | (u32::from(payload[1]) << 8) | (u32::from(payload[2]) << 16);
        let version = (frame_tag >> 1) & 0x07;
        let show_frame = (frame_tag >> 4) & 1;
        let first_part_size = (frame_tag >> 5) as usize;
        if version > 3 || show_frame != 1 {
            return None;
        }
        let part0_end = 10usize.checked_add(first_part_size)?;
        if first_part_size < 4 || part0_end >= payload.len() {
            return None;
        }
        let w = u16::from_le_bytes([payload[6], payload[7]]) & 0x3FFF;
        let h = u16::from_le_bytes([payload[8], payload[9]]) & 0x3FFF;
        if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
            return None;
        }
        dims = Some((u32::from(w), u32::from(h)));

        let part0 = &payload[10..part0_end];
        let mut dec0 = Vp8BoolDecoder::new(part0)?;
        let color_space = dec0.read_bit()?;
        if color_space != 0 {
            return None;
        }
        let _clamping_type = dec0.read_bit()?;
        let seg_enabled = dec0.read_bit()?;
        let mut update_map = 0u32;
        let mut seg_tree_probs = [255u8; 3];
        if seg_enabled != 0 {
            update_map = dec0.read_bit()?;
            let update_data = dec0.read_bit()?;
            if update_data != 0 {
                let _seg_feature_mode = dec0.read_bit()?;
                for _ in 0..4 {
                    if dec0.read_bit()? != 0 {
                        dec0.read_lit(7)?;
                        dec0.read_bit()?;
                    }
                }
                for _ in 0..4 {
                    if dec0.read_bit()? != 0 {
                        dec0.read_lit(6)?;
                        dec0.read_bit()?;
                    }
                }
            }
            if update_map != 0 {
                for p in &mut seg_tree_probs {
                    if dec0.read_bit()? != 0 {
                        *p = dec0.read_lit(8)? as u8;
                    }
                }
            }
        }
        dec0.read_bit()?; // filter_type
        dec0.read_lit(6)?; // loop_filter_level
        dec0.read_lit(3)?; // sharpness_level
        if dec0.read_bit()? != 0 && dec0.read_bit()? != 0 {
            for _ in 0..8 {
                if dec0.read_bit()? != 0 {
                    dec0.read_lit(6)?;
                    dec0.read_bit()?;
                }
            }
        }
        let log2_parts = dec0.read_lit(2)?;
        let num_parts = 1usize << log2_parts;
        let token_tail = &payload[part0_end..];
        let mut part_slices: Vec<&[u8]> = Vec::with_capacity(num_parts);
        if num_parts > 1 {
            let sz_bytes = 3 * (num_parts - 1);
            if token_tail.len() <= sz_bytes {
                return None;
            }
            let mut offset = sz_bytes;
            for i in 0..(num_parts - 1) {
                let off = i * 3;
                let psz = (u32::from(token_tail[off])
                    | (u32::from(token_tail[off + 1]) << 8)
                    | (u32::from(token_tail[off + 2]) << 16)) as usize;
                if psz == 0 {
                    return None;
                }
                let end = offset.checked_add(psz)?;
                if end >= token_tail.len() {
                    return None;
                }
                part_slices.push(&token_tail[offset..end]);
                offset = end;
            }
            part_slices.push(&token_tail[offset..]);
        } else if token_tail.is_empty() {
            return None;
        } else {
            part_slices.push(token_tail);
        }

        // Quantization indices + refresh_entropy_probs (§9.6, §9.9)
        dec0.read_lit(7)?;
        for _ in 0..5 {
            if dec0.read_bit()? != 0 {
                dec0.read_lit(4)?;
                dec0.read_bit()?;
            }
        }
        dec0.read_bit()?; // refresh_entropy_probs

        // Coeff probability updates (§13.4)
        let mut coeff_probs = VP8_DEFAULT_COEFF_PROBS;
        for i in 0..4 {
            for j in 0..8 {
                for k in 0..3 {
                    for l in 0..11 {
                        if dec0.read_bool(VP8_COEFF_UPDATE_PROBS[i][j][k][l])? != 0 {
                            let val = dec0.read_lit(8)? as u8;
                            coeff_probs[i][j][k][l] = val;
                        }
                    }
                }
            }
        }

        let mb_no_skip_coeff = dec0.read_bit()?;
        let prob_skip_false = if mb_no_skip_coeff != 0 {
            Some(dec0.read_lit(8)? as u8)
        } else {
            None
        };

        let mb_cols = usize::from(w).div_ceil(16);
        let mb_rows = usize::from(h).div_ceil(16);
        let mut above_b_modes = vec![0usize; mb_cols * 4];
        let mut mb_rows_info: Vec<(u8, bool)> = Vec::with_capacity(mb_cols * mb_rows);

        // Decode Partition 0 macroblock headers (§11.2 & §11.3)
        for _r in 0..mb_rows {
            let mut left_b_modes = [0usize; 4];
            for c in 0..mb_cols {
                if seg_enabled != 0 && update_map != 0 {
                    // 4-way tree in seg_tree_probs
                    let mut idx = 0usize;
                    let tree = [2i8, 4, -1, -2, -3, -4];
                    loop {
                        let b = dec0.read_bool(seg_tree_probs[idx >> 1])?;
                        let next = tree[idx + (b as usize)];
                        if next <= 0 {
                            break;
                        }
                        idx = next as usize;
                    }
                }
                let skip_coeff = if let Some(p_skip) = prob_skip_false {
                    dec0.read_bool(p_skip)? != 0
                } else {
                    false
                };
                let y_mode = dec0.read_tree(&VP8_KF_YMODE_TREE, &VP8_KF_YMODE_PROBS)?;
                if y_mode == 4 {
                    // B_PRED: read 16 4x4 subblock intra modes
                    for left_mode in &mut left_b_modes {
                        for sx in 0..4 {
                            let above = above_b_modes[c * 4 + sx];
                            let left = *left_mode;
                            let bmode = dec0
                                .read_tree(&VP8_BMODE_TREE, &VP8_KF_BMODE_PROBS[above][left])?
                                as usize;
                            above_b_modes[c * 4 + sx] = bmode;
                            *left_mode = bmode;
                        }
                    }
                } else {
                    let mapped = map_ymode_to_bmode(y_mode);
                    for sx in 0..4 {
                        above_b_modes[c * 4 + sx] = mapped;
                    }
                    left_b_modes = [mapped; 4];
                }
                let _uv_mode = dec0.read_tree(&VP8_UV_MODE_TREE, &VP8_KF_UV_MODE_PROBS)?;
                mb_rows_info.push((y_mode, skip_coeff));
            }
        }

        // Decode DCT token partitions (§13.1 & §13.2)
        let mut part_decoders: Vec<Vp8BoolDecoder<'_>> = part_slices
            .iter()
            .map(|s| Vp8BoolDecoder::new(s))
            .collect::<Option<Vec<_>>>()?;

        // Non-zero context per column: [Y0, Y1, Y2, Y3, U0, U1, V0, V1, Y2_dc]
        let mut above_nz = vec![[0u8; 9]; mb_cols];
        for r in 0..mb_rows {
            let mut left_nz = [0u8; 9];
            let dec_tok = &mut part_decoders[r % num_parts];
            for c in 0..mb_cols {
                let (y_mode, skip_coeff) = mb_rows_info[r * mb_cols + c];
                if skip_coeff {
                    // Skipped macroblock clears Y/U/V nz contexts (and Y2 if not B_PRED)
                    for i in 0..8 {
                        above_nz[c][i] = 0;
                        left_nz[i] = 0;
                    }
                    if y_mode != 4 {
                        above_nz[c][8] = 0;
                        left_nz[8] = 0;
                    }
                    continue;
                }
                let y_type = if y_mode != 4 {
                    let ctx = usize::from(above_nz[c][8] + left_nz[8]);
                    let nz = decode_block_tokens(dec_tok, &coeff_probs[1], 0, ctx)?;
                    above_nz[c][8] = nz;
                    left_nz[8] = nz;
                    0usize
                } else {
                    3usize
                };
                let y_first = if y_type == 0 { 1usize } else { 0usize };
                for left_y in left_nz.iter_mut().take(4) {
                    for above_x in above_nz[c].iter_mut().take(4) {
                        let ctx = usize::from(*above_x + *left_y);
                        let nz = decode_block_tokens(dec_tok, &coeff_probs[y_type], y_first, ctx)?;
                        *above_x = nz;
                        *left_y = nz;
                    }
                }
                for plane_off in [4usize, 6usize] {
                    for sy in 0..2 {
                        for sx in 0..2 {
                            let ctx =
                                usize::from(above_nz[c][plane_off + sx] + left_nz[plane_off + sy]);
                            let nz = decode_block_tokens(dec_tok, &coeff_probs[2], 0, ctx)?;
                            above_nz[c][plane_off + sx] = nz;
                            left_nz[plane_off + sy] = nz;
                        }
                    }
                }
            }
        }

        Some(())
    };
    inner()?;
    dims
}

#[cfg(test)]
pub(crate) fn validate_vp8_keyframe_payload(payload: &[u8]) -> bool {
    validate_vp8_keyframe_dimensions(payload).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vp8_keyframe_validator_checks_cwebp_and_rejects_truncations() {
        let vp8_8x8 = vec![
            0xd0, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x08, 0x00, 0x08, 0x00, 0x02, 0x00, 0x34, 0x25,
            0xa0, 0x02, 0x74, 0xba, 0x01, 0xf8, 0x00, 0x03, 0xb0, 0x00, 0xfe, 0xdf, 0x80, 0x3f,
            0xf1, 0xbb, 0x71, 0x86, 0xfc, 0x17, 0x7f, 0xe1, 0x57, 0xc6, 0xe4, 0x2c, 0x28, 0x00,
        ];
        assert!(validate_vp8_keyframe_payload(&vp8_8x8));
        let full_16x16_webp = [
            0x52, 0x49, 0x46, 0x46, 0x88, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x20, 0x7c, 0x00, 0x00, 0x00, 0xd0, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00,
            0x10, 0x00, 0x02, 0x00, 0x34, 0x25, 0xb0, 0x02, 0x74, 0xba, 0x00, 0xb2, 0x00, 0xca,
            0x36, 0x22, 0x14, 0x25, 0x02, 0xa6, 0x39, 0x0e, 0x00, 0x00, 0xfe, 0xfd, 0xb7, 0x4d,
            0x4d, 0x84, 0x4b, 0x97, 0x0a, 0x3f, 0x32, 0x4e, 0x42, 0xb1, 0xe6, 0x73, 0x42, 0x3b,
            0x1a, 0x4b, 0xec, 0x17, 0x09, 0xe9, 0x69, 0x99, 0xbe, 0xc4, 0x3d, 0x4c, 0x0f, 0x9b,
            0x55, 0xb9, 0x39, 0x24, 0xc6, 0x79, 0xec, 0x01, 0xbb, 0xde, 0xdd, 0x1c, 0x9f, 0x5e,
            0x9f, 0x33, 0xae, 0x66, 0xf8, 0xe3, 0x68, 0xbe, 0x08, 0x68, 0xcd, 0xff, 0xb3, 0xc8,
            0x9d, 0x50, 0xf6, 0x37, 0x6f, 0xd6, 0xbd, 0x3f, 0x9c, 0xf3, 0xd8, 0x6d, 0xa1, 0xfe,
            0xe7, 0xbd, 0x7d, 0x6b, 0xe1, 0xd2, 0x53, 0xa4, 0xd8, 0x5f, 0xd2, 0x88, 0x9d, 0xfb,
            0x0c, 0xf2, 0x40, 0x00,
        ];
        assert!(validate_vp8_keyframe_payload(&full_16x16_webp[20..]));
        // g32: 32x32 gradient generated via cwebp -v (3 intra4 + 1 intra16, 4 segments)
        let g32_vp8 = [
            0xb0u8, 0x06, 0x00, 0x9d, 0x01, 0x2a, 0x20, 0x00, 0x20, 0x00, 0x3e, 0x91, 0x42, 0x9c,
            0x4a, 0x25, 0xa3, 0xa2, 0xa1, 0xa8, 0x08, 0x00, 0xb0, 0x12, 0x09, 0x6c, 0x3b, 0x80,
            0x18, 0xc7, 0x90, 0xb4, 0xd3, 0xe8, 0x1c, 0x44, 0xee, 0xbf, 0x50, 0x0f, 0xea, 0xb7,
            0x1f, 0xf5, 0xc0, 0x01, 0x08, 0x4c, 0xa5, 0x76, 0x9f, 0x3e, 0x20, 0xe0, 0xd7, 0x67,
            0x89, 0x7f, 0x25, 0x1a, 0x14, 0x00, 0x00, 0xfe, 0xfe, 0xbf, 0x5f, 0x2c, 0x50, 0x63,
            0x6c, 0x44, 0x68, 0xee, 0x08, 0x3d, 0xc6, 0x98, 0x80, 0x37, 0xd4, 0x25, 0xdc, 0xc4,
            0xd7, 0xc8, 0xb2, 0xff, 0xc9, 0x35, 0xfe, 0x8c, 0xdf, 0xec, 0x30, 0x42, 0x91, 0x59,
            0xf9, 0xb9, 0x78, 0xc8, 0x6e, 0xc8, 0xc7, 0x7a, 0xff, 0x81, 0xfd, 0x6e, 0x92, 0x82,
            0x90, 0xe8, 0x47, 0xb5, 0xfd, 0xb5, 0x7f, 0xbc, 0x9f, 0xc1, 0x3b, 0x7e, 0x77, 0x28,
            0x51, 0xc1, 0x7c, 0xf5, 0xa8, 0xf2, 0xf7, 0x4d, 0x2e, 0x90, 0xa0, 0x4b, 0xff, 0xfa,
            0x22, 0x29, 0x11, 0xff, 0xd1, 0x04, 0xd6, 0x21, 0x08, 0xaa, 0x8d, 0x70, 0x04, 0xe0,
            0xb1, 0xcc, 0x85, 0x28, 0xa8, 0x4c, 0x75, 0x18, 0xde, 0xe7, 0xf0, 0x91, 0xaf, 0xbc,
            0x02, 0x3b, 0xb2, 0xdf, 0xe9, 0xc0, 0x7a, 0x8b, 0x10, 0x83, 0x99, 0x83, 0x82, 0x10,
            0x01, 0x57, 0xf0, 0x00, 0x00, 0x00,
        ];
        assert!(validate_vp8_keyframe_payload(&g32_vp8), "g32_vp8");

        // Codex 46-byte counterexample: valid Partition 0 but truncated token stream.
        let codex_ce = [
            0x52u8, 0x49, 0x46, 0x46, 0x26, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x20, 0x19, 0x00, 0x00, 0x00, 0xd0, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x08, 0x00,
            0x08, 0x00, 0x02, 0x00, 0x34, 0x25, 0xa0, 0x02, 0x74, 0xba, 0x01, 0xf8, 0x00, 0x03,
            0xb0, 0x00, 0xfe, 0x00,
        ];
        assert!(!validate_vp8_keyframe_payload(&codex_ce[20..]));

        for (label, payload, trims) in [
            ("8x8", vp8_8x8.as_slice(), [2usize, 6, 12]),
            ("16x16", &full_16x16_webp[20..], [2usize, 6, 12]),
            // g32 ends in 3 zero flush bytes (accepted by dwebp up to -3; -4 is NOT_ENOUGH_DATA).
            ("g32", g32_vp8.as_slice(), [4usize, 6, 12]),
        ] {
            for trim in trims {
                assert!(
                    !validate_vp8_keyframe_payload(&payload[..payload.len() - trim]),
                    "{label} truncated by -{trim} bytes must be rejected"
                );
            }
        }

        // Codex R6 Major 8: exact 234-byte 18x27 libwebp q=75 WebP where high byte holds final valid bits.
        let codex_18x27_webp: [u8; 234] = [
            0x52, 0x49, 0x46, 0x46, 0xe2, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x20, 0xd6, 0x00, 0x00, 0x00, 0x50, 0x06, 0x00, 0x9d, 0x01, 0x2a, 0x12, 0x00,
            0x1b, 0x00, 0x3e, 0x91, 0x3e, 0x98, 0x48, 0x25, 0xa3, 0xa2, 0xa1, 0x30, 0x18, 0x08,
            0x00, 0xb0, 0x12, 0x09, 0x69, 0x00, 0x0c, 0xe0, 0x1a, 0x8f, 0x58, 0x9d, 0xfa, 0x19,
            0x6f, 0x90, 0x7e, 0xb7, 0x16, 0x12, 0xab, 0x80, 0x0b, 0xcf, 0x57, 0x34, 0x15, 0xd3,
            0xe8, 0x5c, 0x0b, 0xa4, 0x42, 0x85, 0x4f, 0x2e, 0x80, 0x00, 0xfe, 0xf9, 0x62, 0x31,
            0x31, 0x2a, 0xcf, 0xf1, 0xd5, 0x17, 0xf6, 0xc7, 0x58, 0x21, 0xff, 0xa0, 0x14, 0x9c,
            0x53, 0xe8, 0x1a, 0x40, 0x09, 0x17, 0x2a, 0xe6, 0x6f, 0xa5, 0x2c, 0xa9, 0x3d, 0x4f,
            0x02, 0x37, 0x8e, 0xae, 0x95, 0x5c, 0x98, 0x66, 0xde, 0x71, 0xbf, 0x9e, 0x50, 0x46,
            0xa0, 0x8c, 0xda, 0x31, 0x5c, 0xd9, 0x17, 0xb1, 0x9b, 0xc6, 0xc7, 0x5a, 0x59, 0x59,
            0xb1, 0x8d, 0xb6, 0xd9, 0x82, 0x44, 0x9b, 0x89, 0x2d, 0xdc, 0x43, 0x3c, 0x3d, 0x9f,
            0x96, 0x8d, 0x04, 0x3f, 0x33, 0x0f, 0xbf, 0xa3, 0x6c, 0xf9, 0x41, 0x64, 0x6f, 0xd6,
            0xb3, 0x35, 0x71, 0xfd, 0x60, 0x9e, 0x74, 0x8b, 0xb7, 0xa7, 0x99, 0x4a, 0x7b, 0xf9,
            0x55, 0xba, 0xed, 0x1f, 0xdd, 0xcf, 0x0c, 0xfe, 0xd0, 0x32, 0xe9, 0xda, 0xf5, 0xb4,
            0xf9, 0x92, 0xf4, 0x5e, 0xb7, 0x23, 0x10, 0xd7, 0x22, 0x37, 0xfd, 0xfc, 0x87, 0xff,
            0x04, 0x0b, 0x1c, 0xf8, 0x40, 0xc8, 0x7f, 0x7f, 0x43, 0x86, 0xb9, 0x2e, 0x19, 0x63,
            0xad, 0xbd, 0x85, 0x4d, 0x20, 0x71, 0x8e, 0x00, 0x00, 0x00,
        ];
        assert!(
            validate_vp8_keyframe_payload(&codex_18x27_webp[20..]),
            "valid 234-byte 18x27 libwebp sample must be accepted"
        );
        for trim in [4usize, 6, 8] {
            let vp8 = &codex_18x27_webp[20..];
            assert!(
                !validate_vp8_keyframe_payload(&vp8[..vp8.len() - trim]),
                "codex_18x27 truncated by -{trim} bytes must be rejected"
            );
        }
    }
}
