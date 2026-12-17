//! The GNU Windows target uses the same miniaudio backend with bindings
//! that support its enum representation. Keep the adapter surface tiny.
use super::mixer::RATE;
use anyhow::Result;
use miniaudio::{
    Backend, Context, Decoder, DecoderConfig, Device, DeviceConfig, DeviceType, Format, FramesMut,
};

pub(super) struct Output(Device);
impl Output {
    pub fn open(
        test_sink: bool,
        mut callback: impl FnMut(&mut [f32]) + Send + 'static,
    ) -> Result<Self> {
        let choices = if test_sink {
            &[Backend::Null][..]
        } else {
            &[Backend::Wasapi, Backend::DSound, Backend::WinMM]
        };
        let mut config = DeviceConfig::new(DeviceType::Playback);
        config.playback_mut().set_format(Format::F32);
        config.playback_mut().set_channels(2);
        config.set_sample_rate(RATE);
        config.set_period_size_in_frames(256);
        config.set_periods(3);
        let mut device = Device::new(Some(Context::new(choices, None)?), &config)?;
        device.set_data_callback(move |_, out, _| callback(out.as_samples_mut::<f32>()));
        device.start()?;
        Ok(Self(device))
    }
    pub fn is_started(&self) -> bool {
        self.0.is_started()
    }
    pub fn stop(&mut self) -> Result<()> {
        Ok(self.0.stop()?)
    }
}
pub(super) struct Song(Decoder);
impl Song {
    pub fn new(bytes: Vec<u8>) -> Option<Self> {
        let config = DecoderConfig::new(Format::F32, 2, RATE);
        Decoder::from_memory(bytes, Some(&config))
            .ok()
            .filter(|d| d.output_format() == Format::F32 && d.output_channels() == 2)
            .map(Self)
    }
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        self.0
            .read_pcm_frames(&mut FramesMut::wrap(out, Format::F32, 2)) as usize
    }
    pub fn rewind(&mut self) -> bool {
        self.0.seek_to_pcm_frame(0).is_ok()
    }
}
