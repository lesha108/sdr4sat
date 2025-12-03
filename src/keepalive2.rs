use crate::constants::*;
use anyhow::Result;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use wasapi::*;
use yagi::nco::*;

// драйвер вывода звука для поддержки потока с уровнем выше 0
// должен предотвращать заморозку потока при отсутствии дркгого входного сигнала
// для работы через виртуальные кабели, например для смешивания с сигналом WSJT-X
// параметры звуковой карты
pub struct AudioKeepalive {
    nco: Arc<Mutex<Osc>>,
    thread_stop_flag: Arc<AtomicBool>,
    thread_hahdle: Option<std::thread::JoinHandle<()>>,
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
            thread_stop_flag: Arc::new(AtomicBool::new(false)),
            thread_hahdle: None,
        }
    }

    // остановка проигрывания звука
    fn stop_stream(&mut self) {
        if let Some(hnd) = self.thread_hahdle.take() {
            self.thread_stop_flag.store(true, Ordering::Relaxed);
            hnd.join().ok(); // не важно была ли паника в потоке?
            self.thread_stop_flag.store(false, Ordering::Relaxed);
        }
    }

    // перечень звуковых карт WASAPI для выбора устройства вывода звука
    pub fn get_sink_names() -> Vec<String> {
        let enumerator = DeviceEnumerator::new().unwrap();
        let devcoll = enumerator
            .get_device_collection(&Direction::Render)
            .unwrap();
        devcoll
            .into_iter()
            .map(|device| {
                let name = device
                    .unwrap()
                    .get_friendlyname()
                    .unwrap_or_else(|_| "Unknown".to_string());
                name.clone()
            })
            .collect()
    }

    pub fn start_keepalive(
        &mut self,
        name: String, // название выхода аудиокарты
    ) -> Result<()> {
        // Stop current stream if running
        self.stop_stream();

        let nco2 = self.nco.clone();
        let stop_clone = self.thread_stop_flag.clone();
        let handle = thread::spawn(move || {
            initialize_mta().unwrap();

            // ищем устройство по имени
            let enumerator = DeviceEnumerator::new().unwrap();
            let devcoll = enumerator
                .get_device_collection(&Direction::Render)
                .unwrap();

            let devopt = devcoll.into_iter().find(|x| {
                x.as_ref()
                    .unwrap()
                    .get_friendlyname()
                    .map(|y| y == name)
                    .unwrap_or(false)
            });
            let device = if let Some(dev) = devopt {
                //println!("Audio {} found!", name);
                dev.unwrap()
            } else {
                // дичь если нет звуковухи вообще
                println!("Audio {} not found", name);
                enumerator.get_default_device(&Direction::Render).unwrap()
            };

            let channels = 2;
            println!(
                "Starting sink on device: {}",
                &device.get_friendlyname().unwrap()
            );
            let mut audio_client = device.get_iaudioclient().unwrap();
            let desired_format = WaveFormat::new(32, 32, &SampleType::Float, 48000, channels, None);

            // Check if the desired format is supported.
            let needs_convert = match audio_client.is_supported(&desired_format, &ShareMode::Shared)
            {
                Ok(None) => {
                    //println!("Device supports format {:?}", desired_format);
                    false
                }
                Ok(Some(modified)) => {
                    println!(
                        "Device doesn't support format:\n{:#?}\nClosest match is:\n{:#?}",
                        desired_format, modified
                    );
                    true
                }
                Err(err) => {
                    println!(
                        "Device doesn't support format:\n{:#?}\nError: {}",
                        desired_format, err
                    );
                    println!("Repeating query with format as WAVEFORMATEX");
                    let desired_formatex = desired_format.to_waveformatex().unwrap();
                    match audio_client.is_supported(&desired_formatex, &ShareMode::Shared) {
                        Ok(None) => {
                            println!("Device supports format {:?}", desired_formatex);
                            false
                        }
                        Ok(Some(modified)) => {
                            println!(
                                "Device doesn't support format:\n{:#?}\nClosest match is:\n{:#?}",
                                desired_formatex, modified
                            );
                            true
                        }
                        Err(err) => {
                            println!(
                                "Device doesn't support format:\n{:#?}\nError: {}",
                                desired_formatex, err
                            );
                            true
                        }
                    }
                }
            };

            // Blockalign is the number of bytes per frame
            let blockalign = desired_format.get_blockalign();
            //println!("Desired playback format: {:?}", desired_format);

            let (def_time, _min_time) = audio_client.get_device_period().unwrap();
            //println!("default period {}, min period {}", def_time, min_time);

            //println!("Initializing device with convert={}", needs_convert);
            let mode = StreamMode::EventsShared {
                autoconvert: needs_convert,
                buffer_duration_hns: def_time,
            };
            audio_client
                .initialize_client(&desired_format, &Direction::Render, &mode)
                .unwrap();
            //println!("initialized playback");

            let h_event = audio_client.set_get_eventhandle().unwrap();

            let render_client = audio_client.get_audiorenderclient().unwrap();

            audio_client.start_stream().unwrap();

            let mut nco = nco2.try_lock().unwrap();

            //println!("WASAPI sink Thread starting loop.");
            //while !stop_clone.load(Ordering::Relaxed) {
            loop {
                let buffer_frame_count = audio_client.get_available_space_in_frames().unwrap();

                let mut data = vec![0u8; buffer_frame_count as usize * blockalign as usize];
                for frame in data.chunks_exact_mut(blockalign as usize) {
                    nco.step();
                    let sample = 0.0001 * nco.sin();
                    let sample_bytes = sample.to_le_bytes();
                    for value in frame.chunks_exact_mut(blockalign as usize / channels) {
                        for (bufbyte, sinebyte) in value.iter_mut().zip(sample_bytes.iter()) {
                            *bufbyte = *sinebyte;
                        }
                    }
                }

                //trace!("write");
                render_client
                    .write_to_device(buffer_frame_count as usize, &data, None)
                    .unwrap();
                //trace!("write ok");
                if h_event.wait_for_event(1000).is_err() || stop_clone.load(Ordering::Relaxed) {
                    println!("WASAPI sink error, stopping playback");
                    audio_client.stop_stream().unwrap();
                    break;
                }
            }
        });

        self.thread_hahdle = Some(handle);

        Ok(())
    }
}
