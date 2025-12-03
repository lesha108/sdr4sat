use egui::*;

use num_format::{Locale, ToFormattedString};
use ringbuf::{HeapCons, HeapRb, traits::*};
use rustfft::{
    Fft, FftPlanner,
    num_complex::{Complex, Complex32},
};
use std::net::Ipv4Addr;
use std::sync::{Arc, RwLock};
use std::time::{Instant};

use serialport::*;

use windows::Win32::System::Power::*;

use crate::audiosink::*;
use crate::audiosource::*;
//use crate::audiosource2::*;
use crate::comptt::*;
use crate::config::*;
use crate::constants::*;
use crate::downstream::DownstreamDriver;
use crate::keepalive::*;
use crate::omnirig::*;
use crate::pluto::*;
use crate::upstream::*;
use crate::usbptt::*;

pub struct SdrApp {
    pluto: PlutoDriver,
    pluto_ip: String,
    ptt_relay: USBPTT,
    ptt_state: PTTState,
    comptt: COMPTTDriver,
    comptt_port: String,
    comptt_ports: Vec<SerialPortInfo>,
    ptt_consumer: HeapCons<bool>,
    //com_ptt_state: Arc<RwLock<PTTState>>, // информация от COMPTT
    omnirig: OmnirigDriver,
    omnirig_port: String,
    omnirig_ports: Vec<SerialPortInfo>,
    xit: Arc<RwLock<XIT>>,
    state: SDRState,

    // buffers
    instream: HeapCons<Complex32>,
    inaudio: Vec<Complex32>,
    freq96: Arc<RwLock<u32>>,
    tx_doppler: Arc<RwLock<i16>>,
    rx_doppler: Arc<RwLock<i16>>,

    // downstream volatile parameters
    mute: Arc<RwLock<bool>>,    // выключение звука
    doppler: Arc<RwLock<bool>>, // включение коррекции доплера

    // upwnstream volatile parameters
    ttone: Arc<RwLock<bool>>, // передача тестового сигнала вместо заука с источника
    compressor: Arc<RwLock<bool>>, // включение компрессора голоса
    dxfilter: Arc<RwLock<bool>>, // включение фильтра высоких частот
    inlevel: Arc<RwLock<f32>>, // уровень сигнала на входе

    // waterfall
    fft_size: usize,
    waterfall: Vec<f32>,
    waterfall_minmax: Vec<(f32, f32)>,
    waterfall_height: usize,
    spectrum: Vec<f32>,
    spectrum_avg: Vec<Vec<f32>>,
    fft: Arc<dyn Fft<f32>>,
    buffer: Vec<Complex<f32>>,
    texture: Option<TextureHandle>,
    texture_spectr: Option<TextureHandle>,
    waterfall_slowdown: WFSlow,
    waterfall_counter: u32,

    // averaging stuff
    nl_buf_idx: usize, // индекс буфера усреднения между последовательными выборками FFT
    nl_buf: Vec<f32>,  // буфер усреднения между последовательными выборками FFT
    nl_avg: f32,       // оценка уровня шума noise level
    // SNR stuff
    snr_max: f32,
    snr_lasttime: Instant,
    snr_db: f32,
    // fft averaging stuff
    fft_buf_idx: usize, // индекс буфера усреднения между последовательными выборками FFT
    downstream: DownstreamDriver,
    upstream: UpstreamDriver,
    audiosink: AudioSink,
    audiosource: AudioSource,
    audiokeepalive: AudioKeepalive,

    // ui vars
    audio_sink_index: usize,
    audio_sink_options: Vec<String>,
    audio_source_index: usize,
    audio_source_options: Vec<String>,
    agc_mode: AGCmode,
    rx_gain: RxGain,
    tx_gain: TxGain,
    audio_keepalive_index: usize,
    audio_keepalive_options: Vec<String>,
}

impl SdrApp {
    /// Called once before the first frame.
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        //cc.egui_ctx.set_visuals(egui::Visuals::dark());

        // Prevent system sleep and display idle timeout
        unsafe {
            let result = SetThreadExecutionState(EXECUTION_STATE(
                ES_CONTINUOUS.0 | ES_SYSTEM_REQUIRED.0 | ES_DISPLAY_REQUIRED.0,
            ));

            if result.0 == 0 {
                println!("Windows unsafe failed.");
                std::process::exit(1);
                //return Err(windows::core::Error::from_win32());
            }
        }
        // EXPERIMENTS ===================
        //let mut a2 = crate::audiosink2::AudioSink::new();
        //let names = crate::audiosink2::AudioSink::get_sink_names();
        //for name in names {
          //  println!("out dev name: {}", name);
        //}
        //let d2 = a2.get_device_by_name("CABLE-A Input (VB-Audio Cable A)".to_string()); 
        //let d2 = a2.start_audiosink("CABLE-A Input (VB-Audio Cable A)".to_string()); 
        //===================

        let mut relay = USBPTT::new();
        let relay_addr = relay.ptt_address();
        println!("PTT Relay: {}", relay_addr);

        // Load previous state or use default
        let state = confy::load("sdr4sat", None).unwrap_or_else(|e| {
            eprintln!("Failed to load config: {}", e);
            SDRState::default()
        });

        // FIFO для обмена между плуто и FFT водопада
        let ring = HeapRb::<Complex32>::new(RING_BUFFER_SIZE);
        let (producer, consumer) = ring.split();

        // FIFO для обмена между плуто и приёмником
        let ring_downstream = HeapRb::<Complex32>::new(RING_BUFFER_SIZE);
        let (producer_downstream, consumer_downstream) = ring_downstream.split();

        // FIFO для обмена между передатчиком и плуто
        let ring_upstream = HeapRb::<Complex32>::new(RING_BUFFER_SIZE);
        let (producer_upstream, consumer_upstream) = ring_upstream.split();

        println!("Starting PlutoSDR...");
        let mut pl = PlutoDriver::new();
        if let Err(e) = pl.start_pluto(
            &state.plutoip,
            producer,
            producer_downstream,
            consumer_upstream,
        ) {
            println!("PlutoSDR failed to start: {}", e);
            //process::exit(1);
        };
        let pluto_ip = state.plutoip.clone();

        let freq96 = Arc::new(RwLock::new((IFSAMPLERATE / 2) as u32));
        let mute = Arc::new(RwLock::new(false));
        let mute2 = mute.clone();
        let ttone = Arc::new(RwLock::new(false));
        let ttone2 = ttone.clone();
        let compressor = Arc::new(RwLock::new(true));
        let compressor2 = compressor.clone();
        let xit = Arc::new(RwLock::new(XIT::try_from(0).unwrap_or_default()));
        let xit2 = xit.clone();
        let tx_doppler = Arc::new(RwLock::new(0));
        let tx_doppler1 = tx_doppler.clone();
        let tx_doppler2 = tx_doppler.clone();
        let rx_doppler = Arc::new(RwLock::new(0));
        let rx_doppler1 = rx_doppler.clone();
        let rx_doppler2 = rx_doppler.clone();
        let dxfilter = Arc::new(RwLock::new(false));
        let dxfilter2 = dxfilter.clone();
        let doppler = Arc::new(RwLock::new(false));
        let doppler1 = doppler.clone();
        let doppler2 = doppler.clone();
        let inlevel = Arc::new(RwLock::new(0.0));
        let inlevel1 = inlevel.clone();

        let fft_size = FFTSIZE;
        let waterfall_height = 256;
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(fft_size);

        // настраиваем сохраненные аудио входы и выходы
        let sinks = AudioSink::get_sink_names();
        let audio_sink_index = if let Some(index) = find_string_index(&sinks, &state.audio_rx) {
            index
        } else {
            0
        };

        let sources = AudioSource::get_source_names();
        let audio_source_index = if let Some(index) = find_string_index(&sources, &state.audio_tx) {
            index
        } else {
            0
        };

        let kas = AudioKeepalive::get_sink_names();
        let audio_keepalive_index =
            if let Some(index) = find_string_index(&kas, &state.audio_keepalive) {
                index
            } else {
                0
            };

        // from downstream to audiosink speakers FIFO
        let rb_producer = HeapRb::<f32>::new(BUFFER_CAPACITY);
        let (producer_a, consumer_a) = rb_producer.split();

        // from audiosource mike to upstream FIFO (v2 - to audiosink sync)
        let rb_producer2 = HeapRb::<f32>::new(BUFFER_CAPACITY);
        let (producer2, consumer2) = rb_producer2.split();

        // from audiosink sync to upstream FIFO (v2 - to audiosink )
        //let rb_producer3 = HeapRb::<f32>::new(BUFFER_CAPACITY);
        //let (producer3, consumer3) = rb_producer3.split();

        // запуск потока вывода звука для поддержки микрофонного входа
        let mut audiokeepalive = AudioKeepalive::new();
        audiokeepalive
            .start_keepalive(kas[audio_keepalive_index].clone())
            .ok();

        // запуск потока вывода звука на динамик
        let mut audiosink = AudioSink::new(consumer_a); //, consumer2, producer3);
        audiosink
            .start_audiosink(sinks[audio_sink_index].clone())
            .ok();

        // запуск приёмника
        let freq96_clone = freq96.clone();
        let mut ds = DownstreamDriver::new();
        ds.start_downstream(
            consumer_downstream,
            producer_a,
            freq96_clone,
            mute2,
            doppler1,
            rx_doppler1,
        )
        .ok();

        // запуск потока микрофона
        let mut audiosource = AudioSource::new(producer2);
        audiosource
            .start_audiosource(sources[audio_source_index].clone())
            .ok();

        // запуск передатчика
        let freq96_clone2 = freq96.clone();
        let mut us = UpstreamDriver::new();
        us.start_upstream(
            consumer2,
            producer_upstream,
            freq96_clone2,
            ttone2,
            compressor2,
            xit2,
            dxfilter2,
            doppler2,
            tx_doppler1,
            inlevel1,
        )
        .ok();

        // подключение к омнириг
        let mut omnirig = OmnirigDriver::new();
        if omnirig
            .start_omnirig(state.omnirig_port.clone(), tx_doppler2, rx_doppler2)
            .is_err()
        {
            println!("Omnirig driver failed. Check COM port!");
        }
        let omnirig_port = state.omnirig_port.clone();
        let omnirig_ports = OmnirigDriver::list_ports().unwrap();

        // FIFO управления PTT из COMPTT
        let rb_ptt = HeapRb::<bool>::new(5);
        let (ptt_producer, ptt_consumer) = rb_ptt.split();

        // подключение comptt к wsjtx
        let mut comptt = COMPTTDriver::new(ptt_producer);
        if comptt.start_comptt(state.comptt_port.clone()).is_err() {
            println!("COM PTT driver failed. Check COM port!");
        }
        let comptt_port = state.comptt_port.clone();
        let comptt_ports = COMPTTDriver::list_ports().unwrap();

        // ui init
        let rx_gain = RxGain::try_from(state.rx_gain).unwrap_or_default();
        let tx_gain = TxGain::try_from(state.tx_gain).unwrap_or_default();
        *xit.write().unwrap() = XIT::try_from(state.xit).unwrap_or_default();

        Self {
            // контекст
            pluto: pl,
            pluto_ip: pluto_ip,
            ptt_relay: relay,
            ptt_state: PTTState::Off,
            omnirig: omnirig,
            omnirig_port: omnirig_port,
            omnirig_ports: omnirig_ports,
            comptt: comptt,
            comptt_port: comptt_port,
            comptt_ports: comptt_ports,
            ptt_consumer: ptt_consumer,
            state: state,
            xit: xit,
            instream: consumer,
            inaudio: vec![Complex::new(0.0, 0.0); fft_size],
            freq96: freq96,
            tx_doppler: tx_doppler,
            rx_doppler: rx_doppler,
            // fft stuff
            fft_size: fft_size,
            waterfall: vec![0.0; fft_size * waterfall_height],
            waterfall_minmax: vec![(0.0, 0.1); waterfall_height],
            waterfall_height: waterfall_height,
            spectrum: vec![0.0; fft_size],
            spectrum_avg: vec![vec![0.0; fft_size]; FFTAVGSAMPLES],
            fft: fft,
            buffer: vec![Complex::new(0.0, 0.0); fft_size],
            texture: None,
            texture_spectr: None,
            // averaging stuff
            nl_buf_idx: 0,
            nl_buf: vec![0.0; NLBUFSAMPLES],
            nl_avg: 0.0,
            snr_max: 0.0,
            // SNR in 2800 passband
            snr_lasttime: Instant::now(),
            snr_db: 0.0,
            fft_buf_idx: 0,
            waterfall_slowdown: WFSlow::X1, // счётчик замедления водопада
            waterfall_counter: 0,
            // audio
            downstream: ds,
            upstream: us,
            audiosink: audiosink,
            audiosource: audiosource,
            audiokeepalive: audiokeepalive,
            // ui stuff
            audio_sink_index: audio_sink_index,
            audio_sink_options: sinks,
            audio_source_index: audio_source_index,
            audio_source_options: sources,
            audio_keepalive_index: audio_keepalive_index,
            audio_keepalive_options: kas,
            agc_mode: AGCmode::SLOWATTACK,
            rx_gain: rx_gain,
            tx_gain: tx_gain,
            // downstream volatile parameters
            mute: mute, // выключение звука
            // upwnstream volatile parameters
            ttone: ttone, // передача тестового сигнала вместо заука с источника
            compressor: compressor, // включение компрессора голоса
            dxfilter: dxfilter,
            doppler: doppler,
            inlevel: inlevel,
        }
    }

    fn save_config(&self) {
        if let Err(e) = confy::store("sdr4sat", None, &self.state) {
            eprintln!("Failed to save config: {}", e);
        }
    }

    fn create_hanning_window(&mut self, size: usize) -> Vec<f32> {
        (0..size)
            .map(|i| {
                let x = i as f32 / (size - 1) as f32;
                0.5 * (1.0 - (2.0 * std::f32::consts::PI * x).cos())
            })
            .collect()
    }

    // Simulate a signal (e.g., sine wave)
    fn refill_fft_buffer(&mut self) -> bool {
        // Precompute FFT hanning window
        static WINDOW: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
        let window = WINDOW.get_or_init(|| self.create_hanning_window(self.fft_size));

        // если в буфер пришло достаточно данных для FFT
        if self.instream.occupied_len() >= self.fft_size {
            self.instream.pop_slice(&mut self.inaudio);
        } else {
            return false; // need to skip FFT calculation
        }

        for i in 0..self.fft_size {
            //self.buffer[i] = self.filter_test.execute(Complex::new(self.inaudio[i] * window[i], 0.0));
            let wnd = Complex::new(window[i], 0.0);
            self.buffer[i] = self.inaudio[i] * wnd;
        }
        true
    }

    // Вычисление FFT, уровня шума, заполнение буфера спектра
    fn process_fft(&mut self) {
        self.fft.process(&mut self.buffer);

        // нижняя часть буфера - положительные частоты - отображение выше центра
        for i in 0..self.fft_size / 2 {
            self.spectrum_avg[self.fft_buf_idx][i + self.fft_size / 2] =
                self.buffer[i].norm() / self.fft_size as f32; // normilize Magnitude
        }
        // верхняя часть буфера - отрицательные частоты - отображение ниже центра
        for i in (self.fft_size / 2)..self.fft_size {
            self.spectrum_avg[self.fft_buf_idx][i - self.fft_size / 2] =
                self.buffer[i].norm() / self.fft_size as f32; // normilize Magnitude
        }
        self.fft_buf_idx = self.fft_buf_idx + 1;
        if self.fft_buf_idx == FFTAVGSAMPLES {
            self.fft_buf_idx = 0;
        }

        // averaging FFT bins for FFTAVGSAMPLES FFT cycles
        for i in 0..self.fft_size {
            let mut sum = 0.0;
            for y in 0..FFTAVGSAMPLES {
                sum = sum + self.spectrum_avg[y][i];
            }
            // заполняем буфер спектра для отображения спектрограммы и водопада
            self.spectrum[i] = sum / FFTAVGSAMPLES as f32;
        }

        // рассчитываем уровень предполагаемой шумовой полки неким эвристическим способом )
        let mut fftclone = self.spectrum.clone();
        fftclone.sort_by(|a, b| a.partial_cmp(b).unwrap()); // минимальные шумовые значения в начале
        // для вычисления уровня шума берем NLSAMPLES минимальных усреднённых значений
        let samples_to_average: Vec<f32> = fftclone.into_iter().take(NLSAMPLES).collect();
        let fft_nl_avg = samples_to_average.iter().sum::<f32>() / samples_to_average.len() as f32; // средний миниамльный шум в FFT

        // усредняем по последовательным FFT для NLBUFSAMPLES
        self.nl_buf[self.nl_buf_idx] = fft_nl_avg;
        self.nl_buf_idx = self.nl_buf_idx + 1;
        if self.nl_buf_idx == NLBUFSAMPLES {
            self.nl_buf_idx = 0;
        }
        // предполагаемый уровень шумовой полки усреднённой по всем спектру и времени
        self.nl_avg = (self.nl_buf.iter().sum::<f32>() / NLBUFSAMPLES as f32).log10();
    }

    // Скролирование водопада вниз и добавление новой строки сверху
    fn update_waterfall(&mut self) {
        // сдвиг строк вниз на 1
        for y in 1..self.waterfall_height {
            for x in 0..self.fft_size {
                self.waterfall[(self.waterfall_height - y) * self.fft_size + x] =
                    self.waterfall[(self.waterfall_height - y - 1) * self.fft_size + x];
            }
            self.waterfall_minmax[self.waterfall_height - y] =
                self.waterfall_minmax[self.waterfall_height - y - 1];
        }

        // Добавление строчки сверху
        let mut min_wf = 0.0;
        for x in 0..self.fft_size {
            if self.spectrum[x] > 1e-6 {
                self.waterfall[x] = self.spectrum[x].log10(); // Log scale
                if self.waterfall[x] < min_wf {
                    min_wf = self.waterfall[x];
                }
            } else {
                self.waterfall[x] = self.nl_avg // Silence floor
            }
        }
        // тут магически подобранное значение для масштаба водопада по вертикали
        self.waterfall_minmax[0] = (min_wf, self.nl_avg + 4.5); // 45 dB от шумовой полки типа
    }

    // Draw the waterfall as a texture
    fn draw_waterfall(&mut self, ui: &mut Ui) {
        self.texture.get_or_insert_with(|| {
            let colorimage =
                ColorImage::filled([self.fft_size, self.waterfall_height], Color32::BLACK);
            // Load the texture only once.
            ui.ctx()
                .load_texture("waterfall", colorimage, Default::default())
        });

        let mut buf_rgb: Vec<u8> = vec![0; self.fft_size * self.waterfall_height * 3];
        for y in 0..self.waterfall_height {
            for x in (0..3 * self.fft_size).step_by(3) {
                let val = self.waterfall[y * self.fft_size + x / 3];
                let norm = remap(
                    val,
                    self.waterfall_minmax[y].0..=self.waterfall_minmax[y].1,
                    0.0..=1.0,
                );

                let (r, g, b) = if norm < 0.125 {
                    (0.0, 0.0, 4.0 * norm + 0.5)
                } else if norm < 0.375 {
                    (0.0, 4.0 * (norm - 0.125), 1.0)
                } else if norm < 0.8 {
                    (4.0 * (norm - 0.375), 1.0, 1.0 - 4.0 * (norm - 0.375))
                } else if norm < 0.99999 {
                    (1.0, 1.0 - 4.0 * (norm - 0.625), 0.0)
                } else {
                    (1.0 - 0.5 * (norm - 0.875), 0.0, 0.0)
                };
                let r = r.clamp(0.0, 1.0);
                let g = g.clamp(0.0, 1.0);
                let b = b.clamp(0.0, 1.0);

                buf_rgb[y * 3 * self.fft_size + x] = (r * 255.0) as u8;
                buf_rgb[y * 3 * self.fft_size + x + 1] = (g * 255.0) as u8;
                buf_rgb[y * 3 * self.fft_size + x + 2] = (b * 255.0) as u8;
            }
        }

        let colorimage = ColorImage::from_rgb([self.fft_size, self.waterfall_height], &buf_rgb);
        self.texture
            .as_mut()
            .unwrap()
            .set(colorimage, TextureOptions::default());

        let response = ui.add(
            Image::from_texture(self.texture.as_ref().unwrap()).sense(Sense::click_and_drag()),
        );

        let hertz_per_pixel = IFSAMPLERATE as f32 / FFTSIZE as f32;
        let bandpass_pixels = 2800.0 / hertz_per_pixel;

        // Use painter to draw on top
        let painter = ui.painter();
        // Get the rect where the image was drawn
        let rect = response.rect;

        // обработка отрисовки позиции мыши
        if response.hovered() {
            // Get mouse position in screen coordinates
            let mouse_pos_screen = ui.ctx().pointer_interact_pos().unwrap_or_default();
            let stroke = Stroke::new(2.0, Color32::WHITE);
            // Convert to image-local coordinates (top-left of image = (0,0))
            let image_top_left = response.rect.min;
            let mouse_in_image = mouse_pos_screen - image_top_left;

            let left_bar_x = mouse_pos_screen.x - bandpass_pixels / 2.0;
            let left_bar = if left_bar_x > 0.0 { left_bar_x } else { 0.0 };
            draw_dashed_line(
                painter,
                Pos2::new(left_bar, rect.top()),
                Pos2::new(left_bar, rect.bottom()),
                stroke,
                10.0,
                5.0,
            ); // 10px dash, 5px gap

            let right_bar_x = mouse_pos_screen.x + bandpass_pixels / 2.0;
            let right_bar = if right_bar_x < rect.right() {
                right_bar_x
            } else {
                rect.right()
            };
            draw_dashed_line(
                painter,
                Pos2::new(right_bar, rect.top()),
                Pos2::new(right_bar, rect.bottom()),
                stroke,
                10.0,
                5.0,
            ); // 10px dash, 5px gap

            // check if clicked
            if response.clicked() {
                let bin = mouse_in_image.x;
                let new_freq_raw = (bin - bandpass_pixels / 2.0) * hertz_per_pixel;
                let new_freq = if new_freq_raw < 0.0 {
                    0.0
                } else if new_freq_raw > IFSAMPLERATE as f32 - bandpass_pixels * hertz_per_pixel {
                    IFSAMPLERATE as f32 - bandpass_pixels * hertz_per_pixel
                } else {
                    new_freq_raw
                };
                //*self.freq96.write().unwrap() = new_freq as u32;
                if *self.doppler.read().unwrap() {
                    let mut tryfreq = (new_freq - *self.rx_doppler.read().unwrap() as f32) as i32;
                    if tryfreq < 0 {
                        // отрабатываем переполнение
                        tryfreq = 0;
                    }
                    if tryfreq > (IFSAMPLERATE as f32 - bandpass_pixels) as i32 {
                        // отрабатываем переполнение
                        tryfreq = (IFSAMPLERATE as f32 - bandpass_pixels) as i32;
                    }
                    *self.freq96.write().unwrap() = tryfreq as u32;
                } else {
                    *self.freq96.write().unwrap() = new_freq as u32;
                }
            }
        }
    }

    // Draw the spectrum as a texture
    fn draw_spectrum(&mut self, ui: &mut Ui) {
        // половина высоты водопада пока
        self.texture_spectr.get_or_insert_with(|| {
            let colorimage =
                ColorImage::filled([self.fft_size, self.waterfall_height / 2], Color32::BLACK);
            // Load the texture only once.
            ui.ctx()
                .load_texture("spectr", colorimage, Default::default())
        });

        // формируем массив RGB пикселей картинки спектра
        let mut buf_rgb: Vec<u8> = vec![0; self.fft_size * self.waterfall_height / 2 * 3];
        for y in 0..self.waterfall_height / 2 {
            for x in (0..3 * self.fft_size).step_by(3) {
                let val = self.waterfall[x / 3];
                let norm = remap(
                    val,
                    self.waterfall_minmax[0].0..=self.waterfall_minmax[0].1,
                    0.0..=1.0,
                );
                let treshold = ((self.waterfall_height / 2) as f32 * norm) as usize;
                let invert = ((self.waterfall_height / 2) - 1 - y) * 3 * self.fft_size + x;
                if y < treshold {
                    buf_rgb[invert] = 255;
                    buf_rgb[invert + 1] = 255;
                    buf_rgb[invert + 2] = 255;
                } else {
                    buf_rgb[invert] = 0;
                    buf_rgb[invert + 1] = 0;
                    buf_rgb[invert + 2] = 127;
                }
            }
        }
        let colorimage = ColorImage::from_rgb([self.fft_size, self.waterfall_height / 2], &buf_rgb);

        self.texture_spectr
            .as_mut()
            .unwrap()
            .set(colorimage, TextureOptions::default());

        // добавляем текстуру спектра на экран
        let response = ui.add(
            Image::from_texture(self.texture_spectr.as_ref().unwrap())
                .sense(Sense::click_and_drag()),
        );

        // Use painter to draw on top
        let painter = ui.painter();
        // Get the rect where the image was drawn
        let rect = response.rect;

        // рисуем сетку поверх картинки спектра
        for i in 0..=10 {
            let x = rect.left() + (i as f32 / 10.0) * rect.width();
            painter.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(1.0, Color32::DARK_GRAY),
            );
        }
        for i in 0..=6 {
            let y = rect.top() + (i as f32 / 6.0) * rect.height();
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0, Color32::DARK_GRAY),
            );
        }

        // рисование полосы пропускания приёма
        let hertz_per_pixel = IFSAMPLERATE as f32 / FFTSIZE as f32;
        // полоса пропускания пусть будет 2.8 кГц
        let bandpass_pixels = 2800.0 / hertz_per_pixel;

        let freq0 = { *self.freq96.read().unwrap() }; // частота настройки в диапазоне 96 кГц

        let freq = if *self.doppler.read().unwrap() {
            let pixeldiff = *self.rx_doppler.read().unwrap() as f32;
            let mut tryfreq = (freq0 as f32 + pixeldiff) as i32;
            if tryfreq < 0 {
                // отрабатываем переполнение
                tryfreq = 0;
            }
            if tryfreq > (IFSAMPLERATE as f32 - bandpass_pixels) as i32 {
                // отрабатываем переполнение
                tryfreq = (IFSAMPLERATE as f32 - bandpass_pixels) as i32;
            }
            tryfreq as u32
        } else {
            freq0
        };

        let bandpass_start = freq as f32 / hertz_per_pixel;

        // пробный расчёт SNR - не к месту, видимо
        let mut max_val = 0.0;
        for i in bandpass_start as usize..(bandpass_start + bandpass_pixels) as usize + 1 {
            if self.spectrum[i] > max_val {
                max_val = self.spectrum[i];
            }
        }
        self.snr_max = max_val.log10();

        let rxdopp = if *self.doppler.read().unwrap() {
            *self.rx_doppler.read().unwrap() as f32
        } else {
            0.0
        };

        // метки частот спутника
        let stroke_marker = Stroke::new(1.0, Color32::YELLOW);
        let tuning_x =
            rect.left() + (IFSAMPLERATE as f32 / 2.0 - 35000.0 + rxdopp) / hertz_per_pixel; // маяк на 35 кГц ниже центральной частоты
        draw_dashed_line(
            painter,
            Pos2::new(tuning_x, rect.top()),
            Pos2::new(tuning_x, rect.bottom()),
            stroke_marker,
            5.0,
            5.0,
        ); // 10px dash, 5px gap

        painter.text(
            rect.left_top() + vec2(tuning_x - 60.0, 0.0),
            Align2::LEFT_TOP,
            format!("BEACON"),
            FontId::proportional(12.0),
            Color32::YELLOW,
        );

        let tuning_x =
            rect.left() + (IFSAMPLERATE as f32 / 2.0 - 30000.0 + rxdopp) / hertz_per_pixel; // нижняя граница на 30 кГц ниже центральной частоты
        draw_dashed_line(
            painter,
            Pos2::new(tuning_x, rect.top()),
            Pos2::new(tuning_x, rect.bottom()),
            stroke_marker,
            5.0,
            5.0,
        ); // 10px dash, 5px gap
        let tuning_x =
            rect.left() + (IFSAMPLERATE as f32 / 2.0 + 30000.0 + rxdopp) / hertz_per_pixel; // верхняя граница на 30 кГц выше центральной частоты
        draw_dashed_line(
            painter,
            Pos2::new(tuning_x, rect.top()),
            Pos2::new(tuning_x, rect.bottom()),
            stroke_marker,
            5.0,
            5.0,
        ); // 10px dash, 5px gap

        // Define rectangle: top-left and bottom-right positions
        let tuning_x = rect.left() + bandpass_start;
        let rect2 = Rect::from_min_size(
            Pos2::new(tuning_x, rect.top()),
            Vec2::new(bandpass_pixels, rect.bottom() - rect.top()),
        );
        painter.rect_filled(rect2, 0.0, Color32::DARK_GRAY.linear_multiply(0.5));

        // red line for freq96
        painter.line_segment(
            [
                Pos2::new(tuning_x, rect.top()),
                Pos2::new(tuning_x, rect.bottom()),
            ],
            Stroke::new(2.0, Color32::DARK_RED),
        );

        // обработка отрисовки позиции мыши
        if response.hovered() {
            // Get mouse position in screen coordinates
            let mouse_pos_screen = ui.ctx().pointer_interact_pos().unwrap_or_default();
            let stroke = Stroke::new(2.0, Color32::WHITE);
            // Convert to image-local coordinates (top-left of image = (0,0))
            let image_top_left = response.rect.min;
            let mouse_in_image = mouse_pos_screen - image_top_left;

            let left_bar_x = mouse_pos_screen.x - bandpass_pixels / 2.0;
            let left_bar = if left_bar_x > 0.0 { left_bar_x } else { 0.0 };
            draw_dashed_line(
                painter,
                Pos2::new(left_bar, rect.top()),
                Pos2::new(left_bar, rect.bottom()),
                stroke,
                10.0,
                5.0,
            ); // 10px dash, 5px gap

            let right_bar_x = mouse_pos_screen.x + bandpass_pixels / 2.0;
            let right_bar = if right_bar_x < rect.right() {
                right_bar_x
            } else {
                rect.right()
            };
            draw_dashed_line(
                painter,
                Pos2::new(right_bar, rect.top()),
                Pos2::new(right_bar, rect.bottom()),
                stroke,
                10.0,
                5.0,
            ); // 10px dash, 5px gap

            // check if clicked
            if response.clicked() {
                let bin = mouse_in_image.x;
                let new_freq_raw = (bin - bandpass_pixels / 2.0) * hertz_per_pixel;
                let new_freq = if new_freq_raw < 0.0 {
                    0.0
                } else if new_freq_raw > IFSAMPLERATE as f32 - bandpass_pixels * hertz_per_pixel {
                    IFSAMPLERATE as f32 - bandpass_pixels * hertz_per_pixel
                } else {
                    new_freq_raw
                };
                if *self.doppler.read().unwrap() {
                    let mut tryfreq = (new_freq - *self.rx_doppler.read().unwrap() as f32) as i32;
                    if tryfreq < 0 {
                        // отрабатываем переполнение
                        tryfreq = 0;
                    }
                    if tryfreq > (IFSAMPLERATE as f32 - bandpass_pixels) as i32 {
                        // отрабатываем переполнение
                        tryfreq = (IFSAMPLERATE as f32 - bandpass_pixels) as i32;
                    }
                    *self.freq96.write().unwrap() = tryfreq as u32;
                } else {
                    *self.freq96.write().unwrap() = new_freq as u32;
                }
            }
        }
    }

    // метки частоты
    fn draw_ruler(&mut self, ui: &mut Ui) {
        // блок для размещения рулетки
        let size = vec2(FFTSIZE as f32, 18.0);
        let (response, painter) = ui.allocate_painter(size, Sense::hover());
        let ruler_rect = response.rect;

        painter.rect_filled(ruler_rect, 0.0, Color32::DARK_BLUE);

        const NUMLABELS: usize = 10;
        let centerfreq = RF_RX_FREQ as usize;
        let start_freq = centerfreq - (IFSAMPLERATE / 2);
        let step_size = FFTSIZE as f32 / NUMLABELS as f32;
        let mut start_x = 0.0;
        let mut print_freq = start_freq;
        for _ in 0..NUMLABELS {
            painter.text(
                ruler_rect.left_top() + vec2(start_x, 0.0),
                Align2::LEFT_TOP,
                format!("{:.3}", print_freq as f32 / 1_000_000.0),
                FontId::proportional(14.0),
                Color32::LIGHT_GRAY,
            );
            start_x += step_size;
            print_freq += IFSAMPLERATE / NUMLABELS;
        }
    }

    // функция для кнопок перестройки частоты приёма
    fn shift_freq(&mut self, shift: i16) {
        const PASSBAND: f32 = 2801.0;
        let freq = *self.freq96.read().unwrap();
        let new_freq_raw = freq as f32 + shift as f32;
        let new_freq = if new_freq_raw < 0.0 {
            0.0
        } else if new_freq_raw > IFSAMPLERATE as f32 - PASSBAND {
            // USB 2800 Hz
            IFSAMPLERATE as f32 - PASSBAND
        } else {
            new_freq_raw
        };
        *self.freq96.write().unwrap() = new_freq as u32;
    }

    // функция переключения режима передачи
    fn switch_ptt(&mut self) {
        match self.ptt_state {
            PTTState::Off => {
                self.pluto.set_tx_powerdown(false).unwrap();
                self.pluto.set_tx_hardware_gain(self.tx_gain).unwrap();
                self.ptt_relay.ptt_on();
                self.ptt_state = PTTState::On;
            }
            PTTState::On => {
                self.ptt_relay.ptt_off();
                self.pluto
                    //.set_tx_hardware_gain((-40).try_into().unwrap())
                    .set_tx_hardware_gain(TxGain::MIN)
                    .unwrap();
                self.pluto.set_tx_powerdown(true).unwrap();
                self.ptt_state = PTTState::Off;
            }
        }
    }
}

impl eframe::App for SdrApp {
    // Called each time the UI needs repainting, which may be many times per second.
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        // получаем новые данные для водопада
        if self.refill_fft_buffer() {
            self.process_fft();
        }

        // замедление водопада - нужно сделать настройку или движок в GUI
        self.waterfall_counter = self.waterfall_counter + 1;
        if self.waterfall_counter == u32::try_from(self.waterfall_slowdown).unwrap() {
            self.update_waterfall();
            self.waterfall_counter = 0;
        }

        // Put your widgets into a `SidePanel`, `TopBottomPanel`, `CentralPanel`, `Window` or `Area`.
        // For inspiration and more examples, go to https://emilk.github.io/egui

        TopBottomPanel::top("top_panel").show(ctx, |ui| {
            // The top panel is often a good place for a menu bar:

            MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                });
                ui.add_space(16.0);

                widgets::global_theme_preference_buttons(ui);
            });
        });

        // здесь виджеты справа на панели
        SidePanel::right("right_panel").show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.heading("RX Control");
            });

            ui.horizontal(|ui| {
                //ui.set_max_width(100.0);
                ui.label("Audio: ");
                let old_index = self.audio_sink_index;
                ComboBox::from_label("Out")
                    .selected_text(&self.audio_sink_options[self.audio_sink_index])
                    .show_ui(ui, |ui| {
                        for (i, option) in self.audio_sink_options.iter().enumerate() {
                            ui.selectable_value(&mut self.audio_sink_index, i, option);
                        }
                    });
                if self.audio_sink_index != old_index {
                    /*println!(
                        "New speaker selection: {}",
                        self.audio_sink_options[self.audio_sink_index]
                    );*/
                    self.state.audio_rx = self.audio_sink_options[self.audio_sink_index].clone();
                    self.audiosink
                        .start_audiosink(self.audio_sink_options[self.audio_sink_index].clone())
                        .ok();
                }
            });

            let prev_checked = *self.mute.read().unwrap();
            let mut mute = prev_checked;
            ui.checkbox(&mut mute, "Mute output audio");
            if mute != prev_checked {
                *self.mute.write().unwrap() = mute;
            }

            //ui.separator();

            ui.horizontal(|ui| {
                ui.label("AGC: ");
                let old_mode = self.agc_mode;
                ComboBox::from_label("mode")
                    .selected_text(String::try_from(self.agc_mode).unwrap())
                    .show_ui(ui, |ui| {
                        for option in AGCmode::ALL.iter() {
                            ui.selectable_value(
                                &mut self.agc_mode,
                                *option,
                                String::try_from(*option).unwrap(),
                            );
                        }
                    });
                if self.agc_mode != old_mode {
                    //println!("New agc selection: {}", String::try_from(self.agc_mode).unwrap());
                    self.pluto
                        .set_rx_channel_gain_control_mode(self.agc_mode)
                        .unwrap();
                    if self.agc_mode == AGCmode::MANUAL {
                        self.pluto.set_rx_hardware_gain(self.rx_gain).unwrap();
                    }
                }
            });

            ui.horizontal(|ui| {
                if self.agc_mode != AGCmode::MANUAL {
                    ui.disable();
                };
                ui.label("Gain: ");
                //              let old_val = self.rx_gain;
                let mut value: i64 = self.rx_gain.into();
                let response = ui.add(Slider::new(&mut value, 1..=73).text("dB").show_value(false));
                if response.drag_stopped() {
                    //println!("Gain Changed to: {:.1}", value);
                    self.rx_gain = value.try_into().unwrap();
                    self.state.rx_gain = value;
                    self.pluto.set_rx_hardware_gain(self.rx_gain).unwrap();
                }
                ui.label(format!("{:.1}", value));
            });

            let prev_checked = *self.doppler.read().unwrap();
            let mut doppler = prev_checked;
            ui.checkbox(&mut doppler, "Doppler correction");
            if doppler != prev_checked {
                *self.doppler.write().unwrap() = doppler;
            }

            ui.horizontal(|ui| {
                ui.label("Waterfall: ");
                let old_mode = self.waterfall_slowdown;
                ComboBox::from_label("slow")
                    .selected_text(String::try_from(self.waterfall_slowdown).unwrap())
                    .show_ui(ui, |ui| {
                        for option in WFSlow::ALL.iter() {
                            ui.selectable_value(
                                &mut self.waterfall_slowdown,
                                *option,
                                String::try_from(*option).unwrap(),
                            );
                        }
                    });
                if self.waterfall_slowdown != old_mode {
                    self.waterfall_counter = 0;
                    /* //println!("New agc selection: {}", String::try_from(self.agc_mode).unwrap());
                    self.pluto
                        .set_rx_channel_gain_control_mode(self.agc_mode)
                        .unwrap();
                    if self.agc_mode == AGCmode::MANUAL {
                        self.pluto.set_rx_hardware_gain(self.rx_gain).unwrap();
                    }*/
                }
            });

            ui.separator();

            ui.vertical_centered(|ui| {
                ui.heading("TX Control");
            });
            ui.horizontal(|ui| {
                ui.label("Audio: ");
                let old_index = self.audio_source_index;
                ComboBox::from_label("In")
                    .selected_text(&self.audio_source_options[self.audio_source_index])
                    .show_ui(ui, |ui| {
                        for (i, option) in self.audio_source_options.iter().enumerate() {
                            ui.selectable_value(&mut self.audio_source_index, i, option);
                        }
                    });
                if self.audio_source_index != old_index {
                    /*println!(
                        "New source audio selection: {}",
                        self.audio_source_options[self.audio_source_index]
                    );*/
                    self.state.audio_tx =
                        self.audio_source_options[self.audio_source_index].clone();
                    self.audiosource
                        .start_audiosource(
                            self.audio_source_options[self.audio_source_index].clone(),
                        )
                        .ok();
                }
            });

            let progress = *self.inlevel.read().unwrap();
            let progress_clamped = progress.clamp(0.0, 1.0);
            ui.add(ProgressBar::new(progress_clamped).text("RMS"));

            let prev_checked = *self.ttone.read().unwrap();
            let mut ttone = prev_checked;
            ui.checkbox(&mut ttone, "Test tone 800 Hz");
            if ttone != prev_checked {
                *self.ttone.write().unwrap() = ttone;
            }

            let prev_checked = *self.compressor.read().unwrap();
            let mut compressor = prev_checked;
            ui.checkbox(&mut compressor, "Voice compressor");
            if compressor != prev_checked {
                *self.compressor.write().unwrap() = compressor;
            }

            let prev_checked = *self.dxfilter.read().unwrap();
            let mut dxfilter = prev_checked;
            ui.checkbox(&mut dxfilter, "DX voice filter");
            if dxfilter != prev_checked {
                *self.dxfilter.write().unwrap() = dxfilter;
            }

            ui.horizontal(|ui| {
                ui.label("Gain: ");
                //                let old_val = self.tx_gain;
                let mut value: i64 = self.tx_gain.into();
                let response = ui.add(
                    Slider::new(&mut value, -40..=0)
                        .text("dB")
                        .show_value(false),
                );
                if response.drag_stopped() {
                    //println!("Gain tx Changed to: {:.1}", value);
                    self.tx_gain = value.try_into().unwrap();
                    self.state.tx_gain = value;
                    if self.ptt_state == PTTState::On {
                        self.pluto.set_tx_hardware_gain(self.tx_gain).unwrap();
                    }
                }
                ui.label(format!("{:.1}", value));
            });

            ui.horizontal(|ui| {
                ui.label("XIT: ");
                let xit = *self.xit.read().unwrap();
                let mut value: i64 = xit.into();
                let response = ui.add(
                    Slider::new(&mut value, -6000..=6000)
                        .text("Hz")
                        .show_value(false),
                );
                if response.drag_stopped() {
                    //println!("XIT Changed to: {:.1}", value);
                    *self.xit.write().unwrap() = XIT::try_from(value).unwrap();
                    self.state.xit = value;
                    //self.pluto.set_tx_hardware_gain(self.tx_gain).unwrap();
                }
                ui.label(format!("{:.1}", value));
            });

            ui.separator();

            // нет ди команд от COM PTT?
            let new_ptt_state = if let Some(e) = self.ptt_consumer.try_pop() {
                if e { PTTState::On } else { PTTState::Off }
            } else {
                self.ptt_state
            };

            // меняем режим передачи по сигналу от COM порта
            if new_ptt_state != self.ptt_state {
                self.switch_ptt();
            }

            // ------ button PTT -----------
            let ptt_color = self.ptt_state.ptt_button_color();
            let ptt_text = self.ptt_state.ptt_button_text();
            ui.scope(|ui| {
                //ui.visuals_mut().widgets.inactive.bg_fill = ptt_color;
                //ui.visuals_mut().widgets.hovered.bg_fill = ptt_color.linear_multiply(1.1);
                //ui.visuals_mut().widgets.active.bg_fill = ptt_color.linear_multiply(0.9);

                if ui
                    .add_sized(
                        [300.0, 60.0],
                        egui::Button::new(RichText::new(ptt_text).size(24.0)).fill(ptt_color),
                    )
                    .clicked()
                {
                    self.switch_ptt();
                }
            });

            ui.separator();

            egui::CollapsingHeader::new("Advanced Options")
                .default_open(false)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Omnirig: ");
                        let old_port = self.omnirig_port.clone();
                        ComboBox::from_label("port")
                            .selected_text(self.omnirig_port.clone())
                            .show_ui(ui, |ui| {
                                for option in &self.omnirig_ports {
                                    ui.selectable_value(
                                        &mut self.omnirig_port,
                                        option.port_name.clone(),
                                        option.port_name.clone(),
                                    );
                                }
                            });
                        if self.omnirig_port != old_port {
                            //println!("New com port selection: {}", self.omnirig_port);
                            self.state.omnirig_port = self.omnirig_port.clone();
                            let tx_doppler2 = self.tx_doppler.clone();
                            let rx_doppler2 = self.rx_doppler.clone();
                            if self
                                .omnirig
                                .start_omnirig(self.omnirig_port.clone(), tx_doppler2, rx_doppler2)
                                .is_err()
                            {
                                println!("Omnirig driver failed. Check COM port!");
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label("Pluto IP: ");
                        let response = ui.text_edit_singleline(&mut self.pluto_ip);
                        if response.lost_focus() {
                            let is_valid = self.pluto_ip.parse::<Ipv4Addr>().is_ok();
                            if is_valid {
                                //println!("New pluto ip! {}", self.pluto_ip);
                                self.state.plutoip = self.pluto_ip.clone();
                            } else {
                                self.pluto_ip = self.state.plutoip.clone();
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        let addr = self.ptt_relay.ptt_address();
                        let label = format!("USB PTT Relay address: {}", addr);
                        ui.label(label);
                    });

                    ui.horizontal(|ui| {
                        ui.label("COM: ");
                        let old_port = self.comptt_port.clone();
                        ComboBox::from_label("PTT port")
                            .selected_text(self.comptt_port.clone())
                            .show_ui(ui, |ui| {
                                for option in &self.comptt_ports {
                                    ui.selectable_value(
                                        &mut self.comptt_port,
                                        option.port_name.clone(),
                                        option.port_name.clone(),
                                    );
                                }
                            });
                        if self.comptt_port != old_port {
                            //println!("New com ptt port selection: {}", self.comptt_port);
                            self.state.comptt_port = self.comptt_port.clone();
                            if self.comptt.start_comptt(self.comptt_port.clone()).is_err() {
                                println!("COM PTT driver failed. Check COM port!");
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label("Audio: ");
                        let old_index = self.audio_keepalive_index;
                        ComboBox::from_label("keepalive")
                            .selected_text(
                                &self.audio_keepalive_options[self.audio_keepalive_index],
                            )
                            .show_ui(ui, |ui| {
                                for (i, option) in self.audio_keepalive_options.iter().enumerate() {
                                    ui.selectable_value(&mut self.audio_keepalive_index, i, option);
                                }
                            });
                        if self.audio_keepalive_index != old_index {
                            /*println!(
                                "New out channel selection: {}",
                                self.audio_keepalive_options[self.audio_keepalive_index]
                            );*/
                            self.state.audio_keepalive =
                                self.audio_keepalive_options[self.audio_keepalive_index].clone();
                            self.audiokeepalive
                                .start_keepalive(
                                    self.audio_keepalive_options[self.audio_keepalive_index]
                                        .clone(),
                                )
                                .ok();
                        }
                    });
                });
        });

        CentralPanel::default().show(ctx, |ui| {
            // The central panel the region left after adding TopPanel's and SidePanel's
            ui.heading("ДОСААФ-85 (RS44) SDR");

            ui.horizontal(|ui| {
                // частота настройки в диапазоне 0..96 кГц
                let offset = {
                    let freq = *self.freq96.read().unwrap();
                    freq as i32
                };

                let xit = *self.xit.read().unwrap();
                let xit_value: i64 = xit.into();

                let rxfreq = if *self.doppler.read().unwrap() {
                    RF_RX_FREQ as i32
                        + (offset - IFSAMPLERATE as i32 / 2)
                        + *self.rx_doppler.read().unwrap() as i32
                } else {
                    RF_RX_FREQ as i32 + (offset - IFSAMPLERATE as i32 / 2)
                };
                let rxf = rxfreq.to_formatted_string(&Locale::en).replace(',', ".");

                let txfreq = if *self.doppler.read().unwrap() {
                    RF_TX_FREQ as i32
                        - (offset + xit_value as i32 - IFSAMPLERATE as i32 / 2) // спутник инверсный, при пвышении чатоты настройк приёма частота передачи уменьшается
                        + *self.tx_doppler.read().unwrap() as i32
                } else {
                    RF_TX_FREQ as i32 - (offset + xit_value as i32 - IFSAMPLERATE as i32 / 2)
                };
                let txf = txfreq.to_formatted_string(&Locale::en).replace(',', ".");

                ui.label(RichText::new("VFO RX:").strong().size(30.0));
                ui.label(
                    RichText::new(rxf)
                        .font(FontId {
                            size: 30.0,
                            family: FontFamily::Name("DSEG7Classic".into()),
                        })
                        .color(egui::Color32::BLUE),
                );

                ui.label(RichText::new(" VFO TX:").strong().size(30.0));
                ui.label(
                    RichText::new(txf)
                        .font(FontId {
                            size: 30.0,
                            family: FontFamily::Name("DSEG7Classic".into()),
                        })
                        .color(egui::Color32::DARK_RED),
                );

                ui.add_space(20.0);
                ui.vertical(|ui| {
                    let drx = format!("Doppler RX: {:>4.0}", *self.rx_doppler.read().unwrap());
                    ui.label(drx);
                    let dtx = format!("Doppler TX: {:>4.0}", *self.tx_doppler.read().unwrap());
                    ui.label(dtx);
                });
                ui.add_space(20.0);
                // обновляем SNR раз в секунду
                if (Instant::now() - self.snr_lasttime).as_secs_f32() > 1.0 {
                    self.snr_db = 10.0 * (self.snr_max - self.nl_avg);
                    self.snr_lasttime = Instant::now();
                }
                let snr = format!("SNR: {:.0} dB", self.snr_db);
                ui.label(RichText::new(snr).strong().size(30.0));
            });

            ui.separator();

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                // spectrum start
                self.draw_spectrum(ui);

                // метки частоты
                self.draw_ruler(ui);

                // watrfall start
                self.draw_waterfall(ui);
            });

            /* ui.label(format!(
                "Debug noise level: {}, max level: {}",
                self.nl_avg, self.waterfall_max
            ));*/

            ui.with_layout(Layout::left_to_right(Align::TOP), |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("-3000").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(-3000);
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("-1000").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(-1000);
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("-300").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(-300);
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("-100").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(-100);
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("0").size(20.0)),
                        )
                        .clicked()
                    {
                        *self.freq96.write().unwrap() = IFSAMPLERATE as u32 / 2;
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("+100").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(100);
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("+300").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(300);
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("+1000").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(1000);
                    };
                    if ui
                        .add_sized(
                            [100.0, 30.0],
                            egui::Button::new(RichText::new("+3000").size(20.0)),
                        )
                        .clicked()
                    {
                        self.shift_freq(3000);
                    };
                });
                //powered_by_egui_and_eframe(ui);
            });
            warn_if_debug_build(ui);
        });

        // repaint waterfall
        ctx.request_repaint();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.ptt_relay.ptt_off();
        self.pluto.set_tx_powerdown(true).unwrap();
        self.pluto
            .set_tx_hardware_gain((-40).try_into().unwrap())
            .unwrap();
        // сохраняем конфиг на диске
        self.save_config();
        // Optional: Reset to default behavior before exit
        unsafe {
            SetThreadExecutionState(EXECUTION_STATE(ES_CONTINUOUS.0));
        }
    }
}

/*fn powered_by_egui_and_eframe(ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label("Powered by ");
        ui.hyperlink_to("egui", "https://github.com/emilk/egui");
        ui.label(" and ");
        ui.hyperlink_to(
            "eframe",
            "https://github.com/emilk/egui/tree/master/crates/eframe",
        );
        ui.label(".");
    });
}*/

// рисует прерывистую линию
fn draw_dashed_line(
    painter: &Painter,
    start: Pos2,
    end: Pos2,
    stroke: Stroke,
    dash_length: f32,
    gap_length: f32,
) {
    let total_length = (end - start).length();
    if total_length == 0.0 {
        return;
    }

    let direction = (end - start).normalized();
    let mut current = start;
    let mut drawing = true;

    while (current - start).length() < total_length {
        let segment_end = if drawing {
            // End of dash segment
            let next = current + direction * dash_length;
            let next = if (next - start).length() > total_length {
                end
            } else {
                next
            };
            painter.line_segment([current, next], stroke);
            next
        } else {
            // Skip gap
            current + direction * gap_length
        };

        current = segment_end;
        drawing = !drawing;
    }
}

fn find_string_index(vec: &[String], target: &str) -> Option<usize> {
    vec.iter().position(|s| s == target)
}

// состояние приём и передача
#[derive(PartialEq, Clone, Copy)]
enum PTTState {
    On,
    Off,
}

impl PTTState {
    pub fn ptt_button_color(&self) -> Color32 {
        match self {
            PTTState::On => Color32::DARK_RED,
            PTTState::Off => Color32::GRAY,
        }
    }

    pub fn ptt_button_text(&self) -> &'static str {
        match self {
            PTTState::On => "Stop PTT",
            PTTState::Off => "Start PTT",
        }
    }
}

// значения для замедления водопада
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WFSlow {
    X1,
    X2,
    X4,
    X8,
    X16,
    X32,
}

impl WFSlow {
    pub const ALL: &'static [WFSlow] = &[
        WFSlow::X1,
        WFSlow::X2,
        WFSlow::X4,
        WFSlow::X8,
        WFSlow::X16,
        WFSlow::X32,
    ];
}

impl TryFrom<WFSlow> for u32 {
    type Error = ();

    fn try_from(val: WFSlow) -> anyhow::Result<Self, Self::Error> {
        match val {
            WFSlow::X1 => Ok(1),
            WFSlow::X2 => Ok(2),
            WFSlow::X4 => Ok(4),
            WFSlow::X8 => Ok(8),
            WFSlow::X16 => Ok(16),
            WFSlow::X32 => Ok(32),
        }
    }
}

impl TryFrom<WFSlow> for String {
    type Error = ();

    fn try_from(val: WFSlow) -> anyhow::Result<Self, Self::Error> {
        match val {
            WFSlow::X1 => Ok("x1".to_string()),
            WFSlow::X2 => Ok("x2".to_string()),
            WFSlow::X4 => Ok("x4".to_string()),
            WFSlow::X8 => Ok("x8".to_string()),
            WFSlow::X16 => Ok("x16".to_string()),
            WFSlow::X32 => Ok("x32".to_string()),
        }
    }
}
