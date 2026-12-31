//! Sound on this machine's speakers.

use std::sync::{Arc, Mutex};

use bigstar_ui_egui::{SoundFill, SoundOutput};
use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{Device, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

struct Output {
    /// Playing for as long as it is here.
    _stream: Stream,
    error: Arc<Mutex<Option<String>>>,
}

impl SoundOutput for Output {
    fn error(&self) -> Option<String> {
        self.error.lock().ok()?.clone()
    }
}

/// Plays `fill` on the default device, in the form that device asks for.
pub fn play(fill: SoundFill) -> Result<Box<dyn SoundOutput>, String> {
    let device = cpal::default_host().default_output_device().ok_or("this computer has no sound output")?;
    let config = device.default_output_config().map_err(|error| format!("the sound output cannot be used: {error}"))?;
    let format = config.sample_format();
    let config = config.into();
    let error = Arc::new(Mutex::new(None));
    let stream = match format {
        SampleFormat::F32 => stream::<f32>(&device, config, fill, error.clone()),
        SampleFormat::I16 => stream::<i16>(&device, config, fill, error.clone()),
        SampleFormat::I32 => stream::<i32>(&device, config, fill, error.clone()),
        SampleFormat::U8 => stream::<u8>(&device, config, fill, error.clone()),
        SampleFormat::U16 => stream::<u16>(&device, config, fill, error.clone()),
        other => return Err(format!("the sound output takes samples of a kind this app does not write ({other})")),
    };
    let stream = stream.and_then(|stream| stream.play().map(|()| stream)).map_err(|error| format!("the sound output did not start: {error}"))?;
    Ok(Box::new(Output { _stream: stream, error }))
}

fn stream<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    mut fill: SoundFill,
    stopped: Arc<Mutex<Option<String>>>,
) -> Result<Stream, cpal::Error> {
    let (channels, rate) = (usize::from(config.channels).max(1), config.sample_rate);
    let mut frames = Vec::new();
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            frames.clear();
            frames.resize(out.len() / channels, [0.0; 2]);
            fill(&mut frames, rate);
            for (out, &frame) in out.chunks_mut(channels).zip(&frames) {
                spread(frame, out);
            }
        },
        move |error| match error.kind() {
            // It goes on playing after these.
            ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => log::debug!("sound output: {error}"),
            _ => {
                if let Ok(mut stopped) = stopped.lock() {
                    *stopped = Some(format!("the sound output stopped: {error}"));
                }
            }
        },
        None,
    )
}

/// Both sides on a device's first two channels, or mixed on its only one; any others stay silent.
fn spread<T: SizedSample + FromSample<f32>>([left, right]: [f32; 2], out: &mut [T]) {
    match out {
        [only] => *only = T::from_sample((left + right) / 2.0),
        [first, second, rest @ ..] => {
            (*first, *second) = (T::from_sample(left), T::from_sample(right));
            rest.fill(T::EQUILIBRIUM);
        }
        [] => {}
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_frame_reaches_a_device_of_any_width() {
        let (mut mono, mut stereo, mut four) = ([9i16; 1], [9i16; 2], [9u8; 4]);
        super::spread([0.5, 0.0], &mut mono);
        super::spread([0.5, -1.0], &mut stereo);
        super::spread([0.5, 0.0], &mut four);
        assert_eq!((mono, stereo, four), ([8192], [16384, i16::MIN], [192, 128, 128, 128]));
    }
}
