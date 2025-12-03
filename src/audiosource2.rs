use crate::constants::*;
use anyhow::Result;
use ringbuf::{HeapProd, traits::*};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use thread_priority::{ThreadPriority, set_current_thread_priority};
use wasapi::*;

// драйвер ввода звука
// параметры звуковой карты
pub struct AudioSource {
    buf: Arc<Mutex<HeapProd<f32>>>,
    thread_stop_flag: Arc<AtomicBool>,
    thread_hahdle: Option<std::thread::JoinHandle<()>>,
}

impl AudioSource {
    pub fn new(inringbuf: HeapProd<f32>) -> Self {
        Self {
            buf: Arc::new(Mutex::new(inringbuf)),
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

    // перечень звуковых карт WASAPIдля выбора устройства ввода звука
    pub fn get_source_names() -> Vec<String> {
        let enumerator = DeviceEnumerator::new().unwrap();
        let devcoll = enumerator
            .get_device_collection(&Direction::Capture)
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

    pub fn start_audiosource(
        &mut self,
        name: String, // название входа аудиокарты
    ) -> Result<()> {
        // Stop current stream if running
        self.stop_stream();

        let buf_2 = self.buf.clone();
        let stop_clone = self.thread_stop_flag.clone();
        let handle = thread::spawn(move || {
            set_current_thread_priority(ThreadPriority::Max)
                .expect("Failed to set thread priority");

            initialize_mta().unwrap();

            // ищем устройство по имени
            let enumerator = DeviceEnumerator::new().unwrap();
            let devcoll = enumerator
                .get_device_collection(&Direction::Capture)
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

            let channels = CHANNELS as usize;
            println!(
                "Starting source on device: {}",
                &device.get_friendlyname().unwrap()
            );
            let mut audio_client = device.get_iaudioclient().unwrap();
            //let desired_format = WaveFormat::new(32, 32, &SampleType::Float, 48000, channels, None);
            let desired_format = WaveFormat::new(16, 16, &SampleType::Int, 48000, channels, None);

            let sup = audio_client.is_supported_exclusive_with_quirks(&desired_format);
            match sup {
                Ok(_) => {
                    println!("Exclusive Supported");
                }
                _ => {
                    println!("Exclusive NOT Supported");
                }
            }

            // Check if the desired format is supported.
            //            let needs_convert = match audio_client.is_supported(&desired_format, &ShareMode::Shared)
            let needs_convert = match audio_client
                .is_supported(&desired_format, &ShareMode::Exclusive)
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
            //println!("Desired capture format: {:?}", desired_format);

            let (_def_time, min_time) = audio_client.get_device_period().unwrap();
            //println!("default period {}, min period {}", def_time, min_time);

            let desired_period = audio_client
                .calculate_aligned_period_near(3 * min_time / 2, Some(128), &desired_format)
                .unwrap();

            //println!("Initializing device with convert={}", needs_convert);
            /*let mode = StreamMode::EventsShared {
                autoconvert: needs_convert,
                buffer_duration_hns: min_time,
            };*/
            let mode = StreamMode::EventsExclusive {
                period_hns: desired_period,
            };
            audio_client
                .initialize_client(&desired_format, &Direction::Capture, &mode)
                .unwrap();
            //println!("initialized capture");

            let h_event = audio_client.set_get_eventhandle().unwrap();

            let buffer_frame_count = audio_client.get_buffer_size().unwrap();

            let render_client = audio_client.get_audiocaptureclient().unwrap();
            let mut sample_queue: VecDeque<u8> = VecDeque::with_capacity(
                100 * blockalign as usize * (1024 + 2 * buffer_frame_count as usize),
            );

            //let session_control = audio_client.get_audiosessioncontrol().unwrap();

            //println!("state before start: {:?}", session_control.get_state());
            audio_client.start_stream().unwrap();
            //println!("state after start: {:?}", session_control.get_state());

            let mut reader = buf_2.try_lock().unwrap();

            //println!("WASAPI source Thread starting loop.");
            loop {
                while sample_queue.len() > blockalign as usize {
                    //debug!("pushing samples");
                    let mut chunk = vec![0u8; blockalign as usize];
                    for element in chunk.iter_mut() {
                        *element = sample_queue.pop_front().unwrap();
                    }
                    // тут должно быть в фрейме два 4 байтных числа из 2 каналов
                    // берем только один канал
                    /*let mut first_bytes = [0u8; 4];
                    first_bytes.copy_from_slice(&chunk[..4]);
                    let sample = <f32>::from_le_bytes(first_bytes);*/
                    let mut first_bytes = [0u8; 2];
                    first_bytes.copy_from_slice(&chunk[..2]);
                    let sample = <i16>::from_le_bytes(first_bytes) as f32 / 32767.0;
                    /*let samples: &[i16] = unsafe {
                        std::slice::from_raw_parts(
                            data.as_ptr() as *const i16,
                            data.len() / 2
                        )
                    };*/
                    // отправляем на обработку семпл в FIFO
                    reader.as_mut().try_push(sample).ok();
                }

                //trace!("write");
                render_client
                    .read_from_device_to_deque(&mut sample_queue)
                    .unwrap();
                //trace!("write ok");
                if h_event.wait_for_event(3000).is_err() || stop_clone.load(Ordering::Relaxed) {
                    //println!("WASAPI source error, stopping capture");
                    audio_client.stop_stream().unwrap();
                    break;
                }
            }
        });

        self.thread_hahdle = Some(handle);

        Ok(())
    }
}
