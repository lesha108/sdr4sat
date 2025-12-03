// написано на основе
// https://github.com/jgaeddert/liquid-dsp/src/modem/src/ampmodem.c

use rustfft::{
    num_complex::{Complex, Complex32},
};
use std::process;
use yagi::filter::*;

pub struct SSBModem {
    // modulation index
    mod_index: f32, //0.99
    // demod and helper objects
    hilbert: FirHilbertFilter,        // hilbert transform (single side-band)
}

impl SSBModem {
    pub fn usbmodem_create(mod_index: f32) -> Self {
        let m = 25;

        // Hilbert transform for single side-band recovery
        let mut hilbert = if let Ok(f) = FirHilbertFilter::new(m, 60.0) {
            f
        } else {
            println!("hilbert rx filter creation failed!");
            process::exit(1);
        };

        hilbert.reset();

        Self {
            mod_index: mod_index,
            hilbert: hilbert,
        }
    }

    // приём спутника в USB
    pub fn ampmodem_demodulate(&mut self, soundsamp: Complex32) -> f32 {
        let (_lsb, usb) = if let Ok(r) = self.hilbert.c2r_execute(soundsamp) {
            r
        } else {
            println!("demod usb failed!");
            (0.0, 0.0)
        };
        let recover = 0.5 * usb / self.mod_index;
        recover
    }

    // передача на спутник в LSB
    pub fn ampmodem_modulate(&mut self, soundsamp: f32) -> Complex32 {
        // push through Hilbert transform
        // LIQUID_AMPMODEM_LSB:
        let x_hat2 = if let Ok(r) = self.hilbert.r2c_execute(soundsamp) {
            r.conj() // conj for LSB
        } else {
            println!("mod lsb failed!");
            Complex::new(0.0, 0.0)
        };
        let recover = x_hat2 * self.mod_index;
        recover
    }
}
