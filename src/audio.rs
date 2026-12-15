//! The shared PC's sound for the remote desktop: captured on the host (loopback of the speakers,
//! through `cpal`/WASAPI) and played on the viewer. A packet is 20 ms of 48 kHz stereo 16-bit PCM
//! (about 1.5 Mbit/s: nothing on a LAN, and no audio codec library is needed).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
/// Samples (both channels) in one 20 ms packet.
pub const PACKET_SAMPLES: usize = RATE as usize / 50 * CHANNELS as usize;
/// The longest packet taken from the network (1 s): a bad host can't make the viewer allocate more.
const MAX_PACKET_BYTES: usize = RATE as usize * CHANNELS as usize * 2;
/// Playback starts when this much sound is waiting (and starts again after running dry).
const PRIME_MS: usize = 80;
/// More than this waiting means the sound runs late: the oldest part is thrown away.
const MAX_MS: usize = 250;

/// A packet as sent: the samples as little-endian bytes.
pub fn encode_packet(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// Pure digital silence (every sample 0): not worth sending, the viewer fills the gap with silence itself.
pub fn is_silent(pcm: &[i16]) -> bool {
    pcm.iter().all(|&s| s == 0)
}

/// A packet as received. None unless it is whole stereo frames of a sensible length.
pub fn decode_packet(bytes: &[u8]) -> Option<Vec<i16>> {
    if bytes.is_empty() || bytes.len() % 4 != 0 || bytes.len() > MAX_PACKET_BYTES {
        return None;
    }
    Some(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
}

/// Gets every captured 20 ms packet (`PACKET_SAMPLES` samples).
pub type OnPacket = Box<dyn FnMut(Vec<i16>) + Send>;
/// Starts capturing the sound this PC plays; dropping the returned guard stops it. A function, so
/// the tests can put a fake in its place.
pub type Source = Arc<dyn Fn(OnPacket) -> Result<Box<dyn Send>, String> + Send + Sync>;

/// The real source: what comes out of this PC's speakers.
pub fn system_source() -> Source {
    Arc::new(|on_packet| capture(on_packet).map(|g| Box::new(g) as Box<dyn Send>))
}

// ------------------------------------------------------------------ streams

/// Keeps a `cpal` stream running on its own thread (streams can't move between threads on every
/// platform); dropping the guard stops it.
struct StreamGuard(Arc<AtomicBool>);

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Build and start a stream on a new thread (`build` runs there); also returns what `build` gave besides the stream.
fn run_stream<I: Send + 'static>(
    build: impl FnOnce() -> Result<(cpal::Stream, I), String> + Send + 'static,
) -> Result<(StreamGuard, I), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let flag = stop.clone();
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || match build().and_then(|(s, info)| s.play().map(|_| (s, info)).map_err(|e| e.to_string())) {
            Ok((stream, info)) => {
                let _ = tx.send(Ok(info));
                while !flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(25));
                }
                drop(stream);
            }
            Err(e) => drop(tx.send(Err(e))),
        })
        .map_err(|e| e.to_string())?;
    let guard = StreamGuard(stop); // stops the thread when it comes to nothing
    let info = rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "the sound device didn't answer".to_string())??;
    Ok((guard, info))
}

// ------------------------------------------------------------------ resampling

/// Linear-interpolation resampler of stereo frames: good enough for desktop sound.
struct Resampler {
    /// Input frames per output frame.
    step: f64,
    /// Where the next output frame lies, counted from the last frame of the previous call.
    pos: f64,
    prev: [f32; 2],
}

impl Resampler {
    fn new(from: u32, to: u32) -> Resampler {
        Resampler { step: (from as f64 / to as f64).max(0.01), pos: 0.0, prev: [0.0; 2] }
    }

    fn process(&mut self, input: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        let n = input.len() as f64;
        while self.pos < n {
            let i = self.pos as usize;
            let a = if i == 0 { self.prev } else { input[i - 1] };
            let (b, t) = (input[i], (self.pos - i as f64) as f32);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            self.pos += self.step;
        }
        self.pos -= n;
        if let Some(&last) = input.last() {
            self.prev = last;
        }
    }
}

// ------------------------------------------------------------------ capture (host)

/// Turns what the device delivers (any rate, channels and format) into 20 ms packets.
struct CapturePipe {
    channels: usize,
    resampler: Resampler,
    out: Vec<[f32; 2]>,
    pcm: Vec<i16>,
    on_packet: OnPacket,
}

impl CapturePipe {
    fn feed(&mut self, samples: impl Iterator<Item = f32>) {
        let all: Vec<f32> = samples.collect();
        // Mono is sent on both sides; more than two channels: the front pair.
        let frames: Vec<[f32; 2]> = all.chunks_exact(self.channels).map(|f| [f[0], f[1.min(self.channels - 1)]]).collect();
        self.out.clear();
        self.resampler.process(&frames, &mut self.out);
        for [l, r] in &self.out {
            self.pcm.extend([to_i16(*l), to_i16(*r)]);
        }
        while self.pcm.len() >= PACKET_SAMPLES {
            let rest = self.pcm.split_off(PACKET_SAMPLES);
            (self.on_packet)(std::mem::replace(&mut self.pcm, rest));
        }
    }
}

fn to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0) as i16
}

fn capture(on_packet: OnPacket) -> Result<StreamGuard, String> {
    run_stream(move || {
        let device = cpal::default_host().default_output_device().ok_or("no sound output on this PC")?;
        // An output device opened as an input is a loopback: it delivers what is being played.
        let cfg = device.default_output_config().map_err(|e| e.to_string())?;
        let channels = cfg.channels() as usize;
        let pipe = CapturePipe { channels, resampler: Resampler::new(cfg.sample_rate(), RATE), out: Vec::new(), pcm: Vec::new(), on_packet };
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => input_stream::<f32>(&device, cfg.config(), pipe),
            SampleFormat::I16 => input_stream::<i16>(&device, cfg.config(), pipe),
            SampleFormat::I32 => input_stream::<i32>(&device, cfg.config(), pipe),
            other => Err(format!("unsupported sound format {other}")),
        }?;
        Ok((stream, ()))
    })
    .map(|(guard, ())| guard)
}

fn input_stream<T: SizedSample>(device: &cpal::Device, config: cpal::StreamConfig, mut pipe: CapturePipe) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    device
        .build_input_stream(config, move |data: &[T], _| pipe.feed(data.iter().map(|&s| f32::from_sample(s))), |_| {}, None)
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ playback (viewer)

/// Sound waiting to be played, in the device's own rate and channels. A little is kept back so
/// network hiccups don't crackle; too much is cut so the sound never falls far behind.
struct Jitter {
    queue: VecDeque<f32>,
    playing: bool,
    prime: usize,
    max: usize,
}

impl Jitter {
    fn new(rate: u32, channels: usize) -> Jitter {
        let per_ms = rate as usize / 1000 * channels;
        Jitter { queue: VecDeque::new(), playing: false, prime: PRIME_MS * per_ms, max: MAX_MS * per_ms }
    }

    fn push(&mut self, samples: impl Iterator<Item = f32>) {
        self.queue.extend(samples);
        if self.queue.len() > self.max {
            self.queue.drain(..self.queue.len() - self.prime);
        }
    }

    /// Fill `out`; whatever is missing is silence, and after running dry the margin is built up again.
    fn pull(&mut self, out: &mut [f32]) {
        self.playing |= self.queue.len() >= self.prime;
        if !self.playing {
            out.fill(0.0);
            return;
        }
        let n = out.len().min(self.queue.len());
        for (o, s) in out.iter_mut().zip(self.queue.drain(..n)) {
            *o = s;
        }
        out[n..].fill(0.0);
        self.playing = n == out.len();
    }
}

/// Plays the packets that arrive on this PC's default output.
pub struct Player {
    jitter: Arc<Mutex<Jitter>>,
    resampler: Resampler,
    channels: usize,
    _guard: StreamGuard,
}

impl Player {
    pub fn start() -> Result<Player, String> {
        let (guard, (rate, channels, jitter)) = run_stream(|| {
            let device = cpal::default_host().default_output_device().ok_or("no sound output on this device")?;
            let cfg = device.default_output_config().map_err(|e| e.to_string())?;
            let (rate, channels) = (cfg.sample_rate(), cfg.channels() as usize);
            let jitter = Arc::new(Mutex::new(Jitter::new(rate, channels)));
            let stream = match cfg.sample_format() {
                SampleFormat::F32 => output_stream::<f32>(&device, cfg.config(), jitter.clone()),
                SampleFormat::I16 => output_stream::<i16>(&device, cfg.config(), jitter.clone()),
                SampleFormat::I32 => output_stream::<i32>(&device, cfg.config(), jitter.clone()),
                other => Err(format!("unsupported sound format {other}")),
            }?;
            Ok((stream, (rate, channels, jitter)))
        })?;
        Ok(Player { jitter, resampler: Resampler::new(RATE, rate), channels, _guard: guard })
    }

    /// Queue one packet (48 kHz stereo i16, as `decode_packet` gives it).
    pub fn push(&mut self, pcm: &[i16]) {
        let frames: Vec<[f32; 2]> = pcm.chunks_exact(2).map(|f| [f[0] as f32 / 32768.0, f[1] as f32 / 32768.0]).collect();
        let mut out = Vec::new();
        self.resampler.process(&frames, &mut out);
        let c = self.channels;
        // The device's channels: mono gets the mix, stereo as it is, more channels the front pair.
        let samples = out.into_iter().flat_map(move |[l, r]| (0..c).map(move |i| match (c, i) {
            (1, _) => (l + r) / 2.0,
            (_, 0) => l,
            (_, 1) => r,
            _ => 0.0,
        }));
        self.jitter.lock().unwrap().push(samples);
    }
}

fn output_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    jitter: Arc<Mutex<Jitter>>,
) -> Result<cpal::Stream, String> {
    let mut buf: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                buf.resize(data.len(), 0.0);
                jitter.lock().unwrap().pull(&mut buf);
                for (o, s) in data.iter_mut().zip(&buf) {
                    *o = T::from_sample(*s);
                }
            },
            |_| {},
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_round_trip_and_bad_ones_are_refused() {
        let pcm: Vec<i16> = (0..PACKET_SAMPLES as i32).map(|i| (i * 37 - 30_000) as i16).collect();
        let bytes = encode_packet(&pcm);
        assert_eq!(bytes.len(), PACKET_SAMPLES * 2);
        assert_eq!(decode_packet(&bytes), Some(pcm));
        assert_eq!(decode_packet(&[]), None);
        assert_eq!(decode_packet(&[1, 2, 3, 4, 5, 6]), None, "not whole stereo frames");
        assert_eq!(decode_packet(&vec![0; MAX_PACKET_BYTES + 4]), None, "too long");
    }

    #[test]
    fn only_all_zero_packets_are_silent() {
        assert!(is_silent(&[0; PACKET_SAMPLES]) && is_silent(&[]));
        let mut quiet = vec![0i16; PACKET_SAMPLES];
        quiet[PACKET_SAMPLES - 1] = -1; // the faintest sound still counts
        assert!(!is_silent(&quiet));
    }

    #[test]
    fn the_player_keeps_a_margin_cuts_lateness_and_fills_gaps_with_silence() {
        let mut j = Jitter::new(1000, 1); // 1 sample per ms: prime 80, max 250
        let mut out = [9.0; 10];
        j.push([1.0; 50].into_iter());
        j.pull(&mut out);
        assert_eq!(out, [0.0; 10], "waits until the margin is there");
        j.push([1.0; 40].into_iter());
        j.pull(&mut out);
        assert_eq!(out, [1.0; 10]);
        let mut big = [0.0; 200];
        j.pull(&mut big); // 80 left: plays them, then silence, and waits for the margin again
        assert_eq!((big[79], big[80]), (1.0, 0.0));
        j.push([1.0; 20].into_iter());
        j.pull(&mut out);
        assert_eq!(out, [0.0; 10]);
        j.push([2.0; 300].into_iter()); // far too late: only the newest 80 are kept
        assert_eq!(j.queue.len(), 80);
        assert!(j.queue.iter().all(|&s| s == 2.0));
    }

    /// By hand, on a PC with a sound card: `cargo test --lib audio -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_real_sound_card_opens() {
        let packets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = packets.clone();
        let capture = system_source()(Box::new(move |p| {
            assert_eq!(p.len(), PACKET_SAMPLES);
            n.fetch_add(1, Ordering::Relaxed);
        }));
        println!("loopback capture: {:?}", capture.as_ref().err());
        let player = Player::start();
        println!("playback: {:?}", player.as_ref().err());
        std::thread::sleep(Duration::from_millis(1500));
        println!("packets captured (none while nothing plays): {}", packets.load(Ordering::Relaxed));
    }

    #[test]
    fn resampling_changes_the_length_and_keeps_the_shape() {
        let ramp: Vec<[f32; 2]> = (0..100).map(|i| [i as f32, -(i as f32)]).collect();
        let mut up = Vec::new();
        let mut r = Resampler::new(24_000, 48_000);
        // In two parts: the join must be seamless.
        r.process(&ramp[..40], &mut up);
        r.process(&ramp[40..], &mut up);
        assert_eq!(up.len(), 200);
        assert!(up.windows(2).all(|w| w[1][0] >= w[0][0]), "still rising");
        let mut down = Vec::new();
        Resampler::new(96_000, 48_000).process(&ramp, &mut down);
        assert_eq!(down.len(), 50);
    }
}
