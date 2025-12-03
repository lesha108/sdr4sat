use anyhow::Result;
use ringbuf::{traits::*, HeapProd, HeapCons};
use rustfft::num_complex::{Complex, Complex32};
use std::process;
use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use yagi::{filter::*, nco::*};

use crate::constants::*;
use crate::ssbmodem::*;

// драйвер приёма SSB сигнала
pub struct DownstreamDriver {
    thread_stop_flag: Arc<AtomicBool>,
    thread_hahdle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for DownstreamDriver {
    fn drop(&mut self) {
        self.stop(); // Ensure thread is joined when DownstreamDriver is dropped
    }
}

impl DownstreamDriver {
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

    // запуск потока приёма и демодуляции
    pub fn start_downstream(
        &mut self,
        mut sourcestream: HeapCons<Complex<f32>>,
        mut sinkstream: HeapProd<f32>,
        freq96: Arc<RwLock<u32>>,
        mute: Arc<RwLock<bool>>,
        doppler: Arc<RwLock<bool>>,
        rx_doppler: Arc<RwLock<i16>>,
    ) -> Result<()> {
        // Stop current stream if running
        self.stop();

        // NCO
        let mut nco_rx = Osc::new(OscScheme::Nco);

        // Low pass SSB filter
        let lp_order = 4; // filter order
        let lp_fc = 0.029; // cutoff frequency
        let lp_f0 = 0.0; // center frequency
        let lp_ap = 1.0; // pass-band ripple
        let lp_as = 40.0; // stop-band attenuation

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
            println!("rx ssb filter creation failed!");
            process::exit(1);
        };

        // SSB Demodulator
        let mut demod = SSBModem::usbmodem_create(MODINDEX);

        // create decimator
        const DECIMFACTOR: usize = 2; // resampling rate (output/input) 48/96
        let mut decimator =
            if let Ok(res) = IirDecimationFilter::<Complex32, f32>::new_default(DECIMFACTOR, 13) {
                res
            } else {
                println!("Err creation decim 96/48");
                process::exit(1);
            };
        let mut buf_decim = vec![Complex32::new(0.0, 0.0); DECIMFACTOR];
        let mut decim_idx = 0;

        let stop_clone = self.thread_stop_flag.clone();
        let handle = thread::spawn(move || {
            //println!("Downstream Thread starting loop.");
            let mut lastoffset: i32 = 0;
            while !stop_clone.load(Ordering::Relaxed) {
                let newoffset = if *doppler.read().unwrap() {
                    *freq96.read().unwrap() as i32 + *rx_doppler.read().unwrap() as i32 // частота настройки в диапазоне 96 кГц
                } else {
                    *freq96.read().unwrap() as i32 // частота настройки в диапазоне 96 кГц
                };

                //let newoffset = { *freq96.read().unwrap() as i32 }; // частота настройки в диапазоне 96 кГц
                if lastoffset != newoffset {
                    lastoffset = newoffset;
                    let radians_per_sample = (2.0
                        * std::f32::consts::PI
                        * (lastoffset - (IFSAMPLERATE as i32 / 2)) as f32)
                        / IFSAMPLERATE as f32;
                    nco_rx.set_phase(0.0);
                    nco_rx.set_frequency(radians_per_sample);
                    //println!("Downstream NCO changed to {}.", lastoffset);
                }

                let sample = if let Some(s) = sourcestream.try_pop() {
                    s
                } else {
                    thread::sleep(Duration::from_micros(1));
                    continue;
                };

                // если звук отключен, то пустые семплы шлём
                let msample = if *mute.read().unwrap() {
                    Complex32::new(0.0, 0.0)
                } else {
                    sample
                };

                // down mix SSB channel into baseband
                nco_rx.step();
                let mixdown_sample = nco_rx.mix_down(msample);

                // SSB Filter
                let filtered_sample = lowpass_ssb_filter.execute(mixdown_sample);

                // Decimation 96->48
                buf_decim[decim_idx] = filtered_sample;
                decim_idx = decim_idx + 1;
                if decim_idx < DECIMFACTOR {
                    continue;
                };
                decim_idx = 0;
                // actual decimation
                let sample48 = decimator.execute(&buf_decim);
                // the rate here is 48000

                // demodulate
                let sound_sample = demod.ampmodem_demodulate(sample48); //* 20.0; 
                sinkstream.try_push(sound_sample).ok();
            }
            //println!("Downstream Thread received stop signal. Exiting.");
        });

        self.thread_hahdle = Some(handle);

        Ok(())
    }
}
