/// UE3 `ECompressionFlags` codec bits (the low 3 bits pick the codec; the
/// remaining bits are compressor hints — memory/speed bias, "for packaging"
/// — that don't affect how a decompressor reads the data).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionCodec {
    None,
    Zlib,
    Lzo,
    Lzx,
}

const COMPRESS_ZLIB: u32 = 0x1;
const COMPRESS_LZO: u32 = 0x2;
const COMPRESS_LZX: u32 = 0x4;

impl CompressionCodec {
    pub fn from_flags(flags: u32) -> Self {
        if flags & COMPRESS_ZLIB != 0 {
            CompressionCodec::Zlib
        } else if flags & COMPRESS_LZO != 0 {
            CompressionCodec::Lzo
        } else if flags & COMPRESS_LZX != 0 {
            CompressionCodec::Lzx
        } else {
            CompressionCodec::None
        }
    }
}
