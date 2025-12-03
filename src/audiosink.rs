use crate::constants::*;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Host, Stream, StreamConfig};
use ringbuf::{HeapCons, traits::*};
use std::sync::{Arc, Mutex};

// драйвер вывода звука
// параметры звуковой карты
pub struct AudioSink {
    buf: Arc<Mutex<HeapCons<f32>>>,
    //mike_in: Arc<Mutex<Caching<Arc<SharedRb<Heap<f32>>>, false, true>>>,
    //mike_out: Arc<Mutex<Caching<Arc<SharedRb<Heap<f32>>>, true, false>>>,
    host: Host,
    current_stream: Option<Stream>,
    current_device: Option<Device>,
    config: Option<StreamConfig>,
}

impl AudioSink {
    pub fn new(outringbuf: HeapCons<f32>,
        //mike_in: Caching<Arc<SharedRb<Heap<f32>>>, false, true>,
        //mike_out: Caching<Arc<SharedRb<Heap<f32>>>, true, false>,
    ) -> Self {
        Self {
            buf: Arc::new(Mutex::new(outringbuf)),
            //mike_in: Arc::new(Mutex::new(mike_in)),
            //mike_out: Arc::new(Mutex::new(mike_out)),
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

    pub fn start_audiosink(
        &mut self,
        name: String, // название выхода аудиокарты
    ) -> Result<()> {
        // Stop current stream if running
        self.stop_stream();

        // ищем устройство по имени
        let device = self.get_device_by_name(name);

        // stereo 48000
        let config = cpal::StreamConfig {
            channels: CHANNELS,
            sample_rate: cpal::SampleRate(SAMPLE_RATE),
            buffer_size: cpal::BufferSize::Default,
        };
        let buf_2 = self.buf.clone();
        //let mike_in2 = self.mike_in.clone();
        //let mike_out2 = self.mike_out.clone();

        // Audio callback: called by CPAL in real-time audio thread
        let stream = device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let mut writer = buf_2.try_lock().unwrap();
                    //let mut mike_out = mike_out2.try_lock().unwrap();
                    //let mut mike_in = mike_in2.try_lock().unwrap();
                    // Fill output buffer from ring buffer
                    for frame in data.chunks_mut(2) {
                        let value = writer.as_mut().try_pop().unwrap_or(0.0);
                        for sample in frame.iter_mut() {
                            *sample = value as f32;
                        }
                        // переливаем с частотой 48000 данные от микрофона в передатчик
                        // если микрофон молчит - пишем все равно 0.0
                        //let mike_value = mike_in.as_mut().try_pop().unwrap_or(0.0);
                        //mike_out.as_mut().try_push(mike_value).ok();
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
    eprintln!("an error occurred on sink stream: {}", err);
}
