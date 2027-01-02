#[cfg(feature = "video-ffmpeg")]
mod ffmpeg;
#[cfg(feature = "video-bink")]
mod infinitier;
#[cfg(feature = "video-bink")]
pub use infinitier::VideoStreamBink;
pub mod playback;

pub fn register_opengb_video_decoders() {
    #[cfg(any(feature = "video-bink", feature = "video-ffmpeg"))]
    use radiance::video::{Codec, register_video_decoder};
    #[cfg(feature = "video-bink")]
    register_video_decoder(Codec::Bik, infinitier::VideoStreamBink::create);
    #[cfg(all(feature = "video-ffmpeg", not(feature = "video-bink")))]
    register_video_decoder(Codec::Bik, ffmpeg::VideoStreamFFmpeg::create);
}
