use crate::constants::*;
use anyhow::{Result, anyhow};
use serialport::*;
use std::{
    io::Write,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

//-----------------------------------------------------------------------------
// Для Omnirig нужно установить ini файлы от PST-ROTATOR
// Драйвер работает с файлом TS-790.ini Его нужно выбрать в настройках омнирига
// Включить режим R1-T1, Нажать кнопку UP+DN
// Скорость ком порта 115200
// ----------------------------------------------------------------------------

// структура для получения данных по доплеру от omnirig
pub struct OmnirigDriver {
    thread_stop_flag: Arc<AtomicBool>,
    thread_hahdle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for OmnirigDriver {
    fn drop(&mut self) {
        self.stop(); // Ensure thread is joined when DownstreamDriver is dropped
    }
}

impl OmnirigDriver {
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

    // для GUI dropdown выбора порта
    pub fn list_ports() -> Result<Vec<SerialPortInfo>> {
        let mut listed_ports =
            available_ports().map_err(|e| anyhow!("Error listing serial ports {}", e))?;
        listed_ports.sort_by_key(|i| i.port_name.clone());
        Ok(listed_ports)
    }

    // запуск потока обмена с Omnirig
    // там должен быть настроен спутник RS44, приём и передача на одном трансивере
    // выбран драйвер HRD.ini
    pub fn start_omnirig(
        &mut self,
        com_port: String,
        tx_doppler: Arc<RwLock<i16>>,
        rx_doppler: Arc<RwLock<i16>>,
    ) -> Result<()> {
        // Stop current stream if running
        self.stop();

        // Настройка UART
        let mut uart_port = serialport::new(com_port, 115200)
            .timeout(Duration::from_millis(20))
            .open()
            .map_err(|e| anyhow!("Failed to open UART: {}", e))?;

        let stop_clone = self.thread_stop_flag.clone();
        let handle = thread::spawn(move || {
            //println!("Omnirig Thread starting loop.");

            let mut rx_freq = 435_600_000u32;
            let mut tx_freq = 145_900_000u32;
            let mut modetxrx: PSTDCMode = PSTDCMode::RX;

            const RCV_BUF_LEN: usize = 128;
            let mut rcv_buf: Vec<u8> = [0; RCV_BUF_LEN].to_vec();
            //let mut rcv_count_raw: usize = 0;
            while !stop_clone.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_micros(10));
                rcv_buf.clear();
                //rcv_count_raw = 0;
                while !stop_clone.load(Ordering::Relaxed) {
                    let mut read_buf: [u8; 1] = [0; 1]; // Читаем по одному символу
                    let res = uart_port.read(&mut read_buf);
                    match res {
                        Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {
                            // закончили приём команды по таймауту
                            break;
                        }
                        Err(e) => {
                            println!("Error reading UART {:?}", e)
                        }
                        Ok(x) => {
                            // начали принимать символы команды, окончание приёма по таймауту 20 мс после последнего символа
                            //rx_timeout = RX_TO;
                            // защита от переполнения буфера
                            if x > 0 && rcv_buf.len() < RCV_BUF_LEN {
                                rcv_buf.push(read_buf[0]);
                                // считаем точку с запятой сигналом окончания команды от омнирига
                                if read_buf[0] == b';' {
                                    break;
                                }
                            } else {
                                // закончили приём команды по переполнению буфера
                                break;
                            }
                        }
                    }
                }
                let rcv_count_raw = rcv_buf.len();

                // at least 1 command supposed to be in buffer
                if rcv_count_raw > 1 {
                    let fullslice = &rcv_buf[0..rcv_count_raw]; // make slice from actual number of chars in buffer - expect one or more commands there
                    // make iterator of commands - may produce empty subslices
                    // chars splitter ;
                    let slice_iter = fullslice.split(|num| num == &b';');
                    for supposed_command in slice_iter {
                        // command string must be at least 2 chars
                        if supposed_command.len() < 2 {
                            continue;
                        }
                        let rcv_count = supposed_command.len();

                        /*println!(
                            "CMD from omnirig: {}",
                            String::from_utf8(supposed_command.to_vec()).expect("Invalid UTF-8")
                        );*/

                        // protocol has 2 letter commands
                        let possible_command = OmnirigCommands::try_from(&supposed_command[0..2]);
                        match possible_command {
                            Ok(cmd) => {
                                match cmd {
                                    OmnirigCommands::FA => {
                                        match rcv_count {
                                            2 => {
                                                // запрос частоты
                                                let mut line: Vec<u8> = Vec::new();
                                                core::write!(line, "FA{:011};", rx_freq).unwrap();
                                                uart_port.write_all(line.as_slice()).ok();
                                                //println!("FA line: {}", String::from_utf8(line).unwrap());
                                                //println!("rx: {} tx: {}", tx_freq, rx_freq);
                                            }
                                            13 => {
                                                // установка частоты
                                                let freq_slice = &supposed_command[2..];
                                                let freq_string =
                                                    String::from_utf8(freq_slice.to_vec())
                                                        .expect("Invalid UTF-8 FA freq");
                                                let freq = freq_string
                                                    .parse::<u32>()
                                                    .expect("Invalid FA freq");
                                                match modetxrx {
                                                    PSTDCMode::RX => {
                                                        rx_freq = freq;
                                                        let diff: i64 = rx_freq as i64 - RF_RX_FREQ;
                                                        if diff.abs() > 10000 {
                                                            // видимо другой спутник выбрали в PST ROTATOR
                                                            *rx_doppler.write().unwrap() = 0i16;
                                                        } else {
                                                            *rx_doppler.write().unwrap() = diff as i16;
                                                        }
                                                    }
                                                    PSTDCMode::TX => {
                                                        tx_freq = freq;
                                                        let diff: i64 = tx_freq as i64 - RF_TX_FREQ;
                                                        if diff.abs() > 5000 {
                                                            // видимо другой спутник выбрали в PST ROTATOR
                                                            *tx_doppler.write().unwrap() = 0i16;
                                                        } else {
                                                            *tx_doppler.write().unwrap() = diff as i16;
                                                        }
                                                    }
                                                }
                                            }
                                            _ => {
                                                // ошибка команды
                                                println!("FA command error len");
                                            }
                                        }
                                    }
                                    OmnirigCommands::FB => {
                                        //println!("FB");
                                        match rcv_count {
                                            2 => {
                                                // запрос частоты
                                                let mut line: Vec<u8> = Vec::new();
                                                core::write!(line, "FB{:011};", tx_freq).unwrap();
                                                uart_port.write_all(line.as_slice()).ok();
                                                //println!("FB line: {}", String::from_utf8(line).unwrap());
                                            }
                                            13 => {
                                                // установка частоты
                                                let freq_slice = &supposed_command[2..];
                                                let freq_string =
                                                    String::from_utf8(freq_slice.to_vec())
                                                        .expect("Invalid UTF-8 FB freq");
                                                tx_freq = freq_string
                                                    .parse::<u32>()
                                                    .expect("Invalid FB freq");
                                            }
                                            _ => {
                                                // ошибка команды
                                                println!("FB command error len");
                                            }
                                        }
                                    }
                                    OmnirigCommands::DC => {
                                        match rcv_count {
                                            3 => {
                                                let mode = &supposed_command[2];
                                                if *mode == b'0' {
                                                    modetxrx = PSTDCMode::TX
                                                } else {
                                                    modetxrx = PSTDCMode::RX
                                                }
                                            }
                                            _ => {
                                                // ошибка команды
                                                println!("DC command error len");
                                            }
                                        }
                                    }
                                }
                            }
                            // 2 letter command not identified or supported
                            Err(_) => {
                                //println!("CMD error");
                            }
                        }
                    }
                }
            }
        });

        self.thread_hahdle = Some(handle);

        Ok(())
    }
}

// Omnirig command set
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OmnirigCommands {
    FA, // установка частоты приёма или передачи
    FB, // установка частоты передачи
    DC, // выбор установки приём или передача
}

impl TryFrom<&[u8]> for OmnirigCommands {
    type Error = ();

    fn try_from(_val: &[u8]) -> Result<Self, Self::Error> {
        match _val {
            b"DC" => Ok(OmnirigCommands::DC),
            b"FA" => Ok(OmnirigCommands::FA),
            b"FB" => Ok(OmnirigCommands::FB),
            _ => Err(()),
        }
    }
}

// TS-790 DC mode from PST-Rotator omnirig
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PSTDCMode {
    TX,
    RX,
}
