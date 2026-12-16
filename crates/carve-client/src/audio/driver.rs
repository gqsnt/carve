//! Safe wrapper around bundled miniaudio with pregenerated target bindings.
use anyhow::Result;
use maudio::{
    audio::sample_rate::SampleRate,
    backend::Backend,
    context::ContextBuilder,
    data_source::sources::decoder::{Borrowed, Decoder, DecoderBuilder, DecoderOps},
    device::{
        Device, DeviceOps,
        device_builder::{DeviceBuilder, DeviceBuilderOps},
    },
};

pub(super) struct Output(Device<f32>);
impl Output {
    pub fn open(
        test_sink: bool,
        mut callback: impl FnMut(&mut [f32]) + Send + 'static,
    ) -> Result<Self> {
        let choices = if test_sink {
            &[Backend::Null][..]
        } else {
            &[
                Backend::CoreAudio,
                Backend::Wasapi,
                Backend::DSound,
                Backend::WinMm,
                Backend::PulseAudio,
                Backend::Alsa,
                Backend::Oss,
            ]
        };
        let cx = ContextBuilder::new()
            .preferred_backends(choices.iter().copied())
            .build()?;
        let mut device = DeviceBuilder::playback()
            .f32()
            .context(&cx)
            .playback_channels(2)
            .sample_rate(SampleRate::Sr48000)
            .period_size_frames(256)
            .with_callback(move |_, out| callback(out))?;
        device.device_start()?;
        Ok(Self(device))
    }
    pub fn is_started(&self) -> bool {
        self.0.is_started()
    }
    pub fn stop(&mut self) -> Result<()> {
        Ok(self.0.device_stop()?)
    }
}
pub(super) struct Song<'a>(Decoder<f32, Borrowed<'a>>);
impl<'a> Song<'a> {
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        DecoderBuilder::new_f32()
            .channels(2)
            .sample_rate(SampleRate::Sr48000)
            .from_memory(bytes)
            .ok()
            .map(Self)
    }
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        self.0.read_pcm_frames_into(out).unwrap_or(0)
    }
    pub fn rewind(&mut self) -> bool {
        self.0.seek_to_pcm_frame(0).is_ok()
    }
}
