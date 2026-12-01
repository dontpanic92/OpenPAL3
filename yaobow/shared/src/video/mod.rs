#[cfg(not(target_os = "ps2"))]
mod ffmpeg;

pub fn register_opengb_video_decoders() {
    #[cfg(not(target_os = "ps2"))]
    {
        use radiance::video::{Codec, register_video_decoder};
        register_video_decoder(Codec::Bik, ffmpeg::VideoStreamFFmpeg::create);
    }
}
