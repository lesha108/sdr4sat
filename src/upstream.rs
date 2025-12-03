use anyhow::Result;
use ringbuf::{HeapCons, HeapProd, traits::*};
use rustfft::num_complex::{Complex, Complex32};
use std::process;
use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use yagi::{filter::*, nco::*};

use crate::constants::*;
use crate::pluto::XIT;
use crate::ssbmodem::*;

// драйвер передачи SSB сигнала
pub struct UpstreamDriver {
    thread_stop_flag: Arc<AtomicBool>,
    thread_hahdle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for UpstreamDriver {
    fn drop(&mut self) {
        self.stop(); // Ensure thread is joined when DownstreamDriver is dropped
    }
}

impl UpstreamDriver {
    pub fn new() -> Self {
        Self {
            thread_stop_flag: Arc::new(AtomicBool::new(false)),
            thread_hahdle: None,
        }
    }

    // нужно вызвать для остановки
    fn stop(&mut self) {
        if let Some(hnd) = self.thread_hahdle.take() {
            self.thread_stop_flag.store(true, Ordering::Relaxed);
            hnd.join().ok(); // не важно была ли паника в потоке?
        }
    }

    // запуск потока передачи и модуляции
    pub fn start_upstream(
        &mut self,
        mut sourcestream: HeapCons<f32>,
        mut sinkstream: HeapProd<Complex<f32>>,
        freq96: Arc<RwLock<u32>>,
        ttone: Arc<RwLock<bool>>,
        compressor_flag: Arc<RwLock<bool>>,
        xit: Arc<RwLock<XIT>>,
        dxfilter: Arc<RwLock<bool>>,
        doppler: Arc<RwLock<bool>>,
        tx_doppler: Arc<RwLock<i16>>,
        inlevel: Arc<RwLock<f32>>,
    ) -> Result<()> {
        // Stop current stream if running
        self.stop();

        // NCO
        let mut nco_tx = Osc::new(OscScheme::Nco);

        // SSB Upmixer Baseband -> 3kHz
        let mut nco_upssb = Osc::new(OscScheme::Nco);
        let radians_per_sample_up =
            (2.0 * std::f32::consts::PI * IF2FREQUENCY as f32) / SAMPLE_RATE as f32;
        /*let radians_per_sample_up =
        (2.0 * std::f32::consts::PI * 5640 as f32) / SAMPLE_RATE as f32;*/
        nco_upssb.set_phase(0.0);
        nco_upssb.set_frequency(radians_per_sample_up);

        // голосовой компрессор
        let mut compressor = Compressor::new(SAMPLE_RATE as f32);

        // test tone 800 Hz
        let mut nco_tt = Osc::new(OscScheme::Nco);
        let radians_per_sample_tt =
            (2.0 * std::f32::consts::PI * TESTTONE as f32) / SAMPLE_RATE as f32;
        nco_tt.set_phase(0.0);
        nco_tt.set_frequency(radians_per_sample_tt);

        // SSB Mmodulator
        let mut usbmod = SSBModem::usbmodem_create(MODINDEX);

        // Band pass SSB filter
        let lp_order = 8; // filter order
        let lp_fc = 0.066; // cutoff frequency
        let lp_f0 = 0.09; // center frequency
        let lp_ap = 1.0; // pass-band ripple
        let lp_as = 80.0; // stop-band attenuation

        let mut bandpass_ssb_filter = if let Ok(f) = IirFilter::<Complex32, f32>::new_prototype(
            IirFilterShape::Ellip,
            IirBandType::Bandpass,
            IirFormat::SecondOrderSections,
            lp_order,
            lp_fc,
            lp_f0,
            lp_ap,
            lp_as,
        ) {
            f
        } else {
            println!("tx ssb filter creation failed!");
            process::exit(1);
        };

        // Low pass SSB filter for LSB
        let lp_order = 3; // filter order
        let lp_fc = 0.083; // cutoff frequency
        let lp_f0 = 0.2; // center frequency
        let lp_ap = 1.0; // pass-band ripple
        let lp_as = 12.0; // stop-band attenuation

        let mut lowpass_ssb_filter = if let Ok(f) = IirFilter::<Complex32, f32>::new_prototype(
            IirFilterShape::Ellip,
            IirBandType::Lowpass,
            IirFormat::SecondOrderSections,
            lp_order,
            lp_fc,
            lp_f0,
            lp_ap,
            lp_as,
        ) {
            f
        } else {
            println!("tx lpf ssb filter creation failed!");
            process::exit(1);
        };

        // create interpolator
        let mut interpolator = if let Ok(res) =
            IirInterpolationFilter::<Complex32, f32>::new_default(INTERPFACTOR, 13)
        {
            res
        } else {
            println!("Err creation interp 48/96");
            process::exit(1);
        };

        let stop_clone = self.thread_stop_flag.clone();
        let handle = thread::spawn(move || {
            //println!("Upstream Thread starting loop.");
            let mut internal = TXInternals::new();
            let mut rms_calc = RmsCalculator::new(1024); // 1024 sample window
            let mut lastoffset: i32 = 0;
            while !stop_clone.load(Ordering::Relaxed) {
                let xit = *xit.read().unwrap();
                let delta: i64 = xit.into();

                let newoffset = if *doppler.read().unwrap() {
                    *freq96.read().unwrap() as i32 + delta as i32
                        - *tx_doppler.read().unwrap() as i32 // частота настройки в диапазоне 96 кГц
                } else {
                    *freq96.read().unwrap() as i32 + delta as i32 // частота настройки в диапазоне 96 кГц
                };

                if lastoffset != newoffset {
                    lastoffset = newoffset;
                    let radians_per_sample = (2.0
                        * std::f32::consts::PI
                        * (((IFSAMPLERATE as i32 / 2) - lastoffset) as f32 //инверсный транспондер
                        - IF2FREQUENCY as f32))
                        / IFSAMPLERATE as f32;
                    nco_tx.set_phase(0.0);
                    nco_tx.set_frequency(radians_per_sample);
                    //println!("Upstream NCO changed to {}.", lastoffset);
                }

                let sample48 = if let Some(ssample) = sourcestream.try_pop() {
                    ssample
                } else {
                    thread::sleep(Duration::from_micros(10));
                    continue;
                };

                let ssample48 = sample48 * 1.0;

                // компрессор
                let compressed = if *compressor_flag.read().unwrap() {
                    compressor.process(ssample48)
                } else {
                    ssample48
                };

                // тестовый тон
                let sample48tt = if *ttone.read().unwrap() {
                    nco_tt.step();
                    nco_tt.sin()
                } else {
                    compressed
                };

                if let Some(rms) = rms_calc.push_sample(sample48tt) {
                    *inlevel.write().unwrap() = rms;
                    //println!("Current RMS: {:.6}", rms);
                }

                // modulator, at 48k audio sample rate
                let mut mod_sample = usbmod.ampmodem_modulate(sample48tt);
                mod_sample.re /= 2.0;
                mod_sample.im /= 2.0;

                // up mix from baseband to 3000 Hz
                // this eliminates a couple of problems happening at baseband
                nco_upssb.step();
                let if2sample = nco_upssb.mix_up(mod_sample);

                // filter SSB bandwidth at 3kHz
                let filtered_sample = bandpass_ssb_filter.execute(if2sample);

                // filter SSB LPF - поднимаем высокие частоты на 10 дб
                let filtered_sample2 = if *dxfilter.read().unwrap() {
                    lowpass_ssb_filter.execute(filtered_sample)
                } else {
                    filtered_sample
                };

                // resample from 48 to 96
                if interpolator
                    .execute(filtered_sample2, &mut internal.buf_interp)
                    .is_err()
                {
                    println!("tx interpolation failed!");
                    process::exit(1);
                };

                // тут в буфере должно быть два семпла
                for interp_idx in 0..INTERPFACTOR {
                    // up mix to SSB channel into baseband
                    nco_tx.step();
                    let sample96if = nco_tx.mix_up(internal.buf_interp[interp_idx]);
                    // пробуем усилить до максимального 16 бит значения
                    let sample_agc = internal.agc(sample96if, 32767.0);

                    // send to Pluto driver FIFO
                    sinkstream.try_push(sample_agc).ok();
                }
            }
            //println!("Upstream Thread received stop signal. Exiting.");
        });

        self.thread_hahdle = Some(handle);

        Ok(())
    }
}

// контекст исполнения потока передачи
struct TXInternals {
    smult: f32, // AGC мультипликатор накопительный
    // буфер интерполятора
    buf_interp: Vec<Complex<f32>>,
    //interp_idx: usize,
}

impl TXInternals {
    fn new() -> Self {
        Self {
            smult: 0.0,
            buf_interp: vec![Complex32::new(0.0, 0.0); INTERPFACTOR],
            //      interp_idx: 0,
        }
    }

    fn agc(&mut self, sample: Complex32, maxvol: f32) -> Complex32 {
        // measure peak value of sample
        let mut peak: f32 = 0.0;
        if sample.re > peak {
            peak = sample.re;
        }
        if sample.re < -peak {
            peak = -sample.re;
        }
        if sample.im > peak {
            peak = sample.im;
        }
        if sample.im < -peak {
            peak = -sample.im;
        }

        // required multiplicator to bring peak to maxvol
        let mut mult = maxvol / peak;
        // limit max. amplification, so that background noise does not get too loud
        if mult > 500_000.0 {
            mult = 500_000.0;
        };
        // slowly adapt smult to mult
        if mult < self.smult {
            // fast attack if signal is loud
            self.smult = mult;
        } else {
            // slow decay for weak signals
            let diff = mult - self.smult;
            self.smult += diff / 25.0; // x.0f = decay rate
            //            self.smult += diff / 1000.0; // x.0f = decay rate
        }
        // do agc
        let re = sample.re * self.smult;
        let im = sample.im * self.smult;
        Complex32::new(re, im)
    }
}

// Simple compressor state
struct Compressor {
    threshold: f32, // in linear (not dB). -20 dB ≈ 0.1
    ratio: f32,
    attack: f32,  // seconds
    release: f32, // seconds
    sample_rate: f32,
    envelope: f32, // smoothed amplitude
    last_time: Option<Instant>,
}

impl Compressor {
    fn new(sample_rate: f32) -> Self {
        // Typical vocal compression settings
        let threshold_db = -20.0; // dB
        let threshold = db_to_lin(threshold_db);
        Self {
            threshold,
            ratio: 4.0,
            attack: 0.01, // 10 ms
            release: 0.2, // 200 ms
            sample_rate,
            envelope: 0.0,
            last_time: None,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let now = Instant::now();
        let dt = if let Some(last) = self.last_time {
            (now - last).as_secs_f32()
        } else {
            1.0 / self.sample_rate
        };
        self.last_time = Some(now);

        let abs_in = input.abs();
        // Smooth envelope with attack/release
        let coeff = if abs_in > self.envelope {
            // Attack phase (fast)
            (-dt / self.attack).exp()
        } else {
            // Release phase (slow)
            (-dt / self.release).exp()
        };
        self.envelope = coeff * self.envelope + (1.0 - coeff) * abs_in;

        // Compute gain reduction
        let gain = if self.envelope > self.threshold {
            let ratio_factor = (1.0 / self.ratio) - 1.0;
            let over = self.envelope / self.threshold;
            let db_over = 20.0 * over.log10();
            let db_reduced = db_over * ratio_factor;
            let reduced_linear = db_to_lin(db_reduced);
            reduced_linear * (self.threshold / self.envelope)
        } else {
            1.0
        };

        // Apply makeup gain (simple +6 dB = *2)
        let makeup = 2.0;
        input * gain * makeup
    }
}

fn db_to_lin(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}

// вычисляем уровень сигнала аудио
struct RmsCalculator {
    window_size: usize,
    buffer: Vec<f32>,
    sum_squares: f32,
}

impl RmsCalculator {
    fn new(window_size: usize) -> Self {
        Self {
            window_size,
            buffer: Vec::with_capacity(window_size),
            sum_squares: 0.0,
        }
    }

    fn push_sample(&mut self, sample: f32) -> Option<f32> {
        // Add new sample to sum of squares
        self.sum_squares += sample * sample;
        self.buffer.push(sample);

        if self.buffer.len() >= self.window_size {
            // Calculate RMS
            let rms = (self.sum_squares / self.window_size as f32).sqrt();

            // Remove oldest sample from sum
            let oldest = self.buffer.remove(0);
            self.sum_squares -= oldest * oldest;

            Some(rms)
        } else {
            None
        }
    }
}

