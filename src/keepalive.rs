use crate::constants::*;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Host, Stream, StreamConfig};
use std::sync::{Arc, Mutex};
use yagi::nco::*;

// драйвер вывода звука для поддержки потока с уровнем выше 0
// должен предотвращать заморозку потока при отсутствии дркгого входного сигнала
// для работы через виртуальные кабели, например для смешивания с сигналом WSJT-X
// параметры звуковой карты
pub struct AudioKeepalive {
    nco: Arc<Mutex<Osc>>,
    host: Host,
    current_stream: Option<Stream>,
    current_device: Option<Device>,
    config: Option<StreamConfig>,
}

impl AudioKeepalive {
    pub fn new() -> Self {
        // NCO
        let mut nco = Osc::new(OscScheme::Nco);
        // пусть будет 21 кГц тон для поддержки
        let radians_per_sample = (2.0 * std::f32::consts::PI * 21000.0) / SAMPLE_RATE as f32;
        nco.set_phase(0.0);
        nco.set_frequency(radians_per_sample);

        Self {
            nco: Arc::new(Mutex::new(nco)),
            host: cpal::default_host(),
            current_stream: None,
            current_device: None,
            config: None,
        }
    }

    // остановка проигрывания звука
    fn stop_stream(&mut self) {
        if let Some(stream) = self.current_stream.take() {
            drop(stream); // This will stop the stream
        }
        self.current_device = None;
        self.config = None;
    }

    // перечень звуковых карт для выбора устройства вывода звука
    pub fn get_sink_names() -> Vec<String> {
        cpal::default_host()
            .output_devices()
            .unwrap()
            .map(|device| {
                let name = device.name().unwrap_or_else(|_| "Unknown".to_string());
                name.clone()
            })
            .collect()
    }

    // устройство по названию
    fn get_device_by_name(&self, name: String) -> Device {
        let devopt = self
            .host
            .output_devices()
            .unwrap()
            .find(|x| x.name().map(|y| y == name).unwrap_or(false));
        if let Some(dev) = devopt {
            dev
        } else {
            // дичь если нет звуковухи вообще
            println!("Audio {} not found", name);
            self.host.default_output_device().unwrap()
        }
    }

    pub fn start_keepalive(
        &mut self,
        name: String, // название выхода аудиокарты
    ) -> Result<()> {
        // Stop current stream if running
        self.stop_stream();

        // ищем устройство по имени
        let device = self.get_device_by_name(name);

        /*for config in device.supported_input_configs()? {
            println!("Available config: {:?}", config);

            / *if config.sample_format() == SampleFormat::I16 {
                return Ok(config.with_max_sample_rate().config());
            }* /
        }*/

        // stereo 48000
        let config = cpal::StreamConfig {
            channels: CHANNELS,
            sample_rate: cpal::SampleRate(SAMPLE_RATE),
            buffer_size: cpal::BufferSize::Default,
        };

        let nco2 = self.nco.clone();
        // Audio callback: called by CPAL in real-time audio thread
        let stream = device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let mut nco = nco2.try_lock().unwrap();
                    // Fill output buffer
                    for frame in data.chunks_mut(2) {
                        nco.step();
                        let value = 0.0001 * nco.sin();
                        //let value = nco.sin();
                        for sample in frame.iter_mut() {
                            *sample = value as f32;
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| anyhow!("Sink audio stream creation fault {}", e))?;

        // Start the stream
        stream.play()?;

        // Store references
        self.current_stream = Some(stream);
        self.current_device = Some(device);
        self.config = Some(config);

        Ok(())
    }
}

fn err_fn(err: cpal::StreamError) {
    eprintln!("an error occurred on keepalive stream: {}", err);
}
