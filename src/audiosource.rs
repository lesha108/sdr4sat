use crate::constants::*;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Host, Stream, StreamConfig};
use ringbuf::{HeapProd, traits::*};
use std::sync::{Arc, Mutex};

// драйвер ввода звука
// параметры звуковой карты
pub struct AudioSource {
    buf: Arc<Mutex<HeapProd<f32>>>,
    host: Host,
    current_stream: Option<Stream>,
    current_device: Option<Device>,
    config: Option<StreamConfig>,
}

impl AudioSource {
    pub fn new(inringbuf: HeapProd<f32>) -> Self {
        Self {
            buf: Arc::new(Mutex::new(inringbuf)),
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

    // перечень звуковых карт для выбора устройства ввода звука
    pub fn get_source_names() -> Vec<String> {
        cpal::default_host()
            .input_devices()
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
            .input_devices()
            .unwrap()
            .find(|x| x.name().map(|y| y == name).unwrap_or(false));
        if let Some(dev) = devopt {
            dev
        } else {
            // дичь если нет звуковухи вообще
            println!("Audio in {} not found", name);
            self.host.default_input_device().unwrap()
        }
    }

    pub fn start_audiosource(
        &mut self,
        name: String, // название входа аудиокарты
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

        /*let mut supported_configs = device
            .supported_input_configs()
            .expect("Failed to get supported configs");
        // Find a config that uses I16
        let sconfig = supported_configs
            .find(|config| config.sample_format() == SampleFormat::I16)
            .expect("No I16 format supported")
            .with_sample_rate(SampleRate(48000));
        let config = sconfig.into();*/
        // stereo 48000
        let config = cpal::StreamConfig {
            channels: CHANNELS,
            sample_rate: cpal::SampleRate(SAMPLE_RATE),
            buffer_size: cpal::BufferSize::Default,
        };
        let buf_2 = self.buf.clone();

        // Audio callback: called by CPAL in real-time audio thread
        let stream = device
            .build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                //move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    let mut reader = buf_2.try_lock().unwrap();
                    // Fill ring buffer from imput
                    let mut channel_counter = 0u8;
                    for &sample in data {
                        // take samples only from one channel - stream must be stereo!!!
                        if channel_counter == 0 {
                            //let samplef = sample as f32 / 32768.0;
                            //reader.as_mut().try_push(samplef).ok();
                            reader.as_mut().try_push(sample).ok();
                            channel_counter += 1;
                        } else {
                            channel_counter = 0;
                        };
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| anyhow!("Source audio stream creation fault {}", e))?;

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
    println!("an error occurred on source stream: {}", err);
}
