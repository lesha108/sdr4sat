use anyhow::{Result, anyhow};
use ringbuf::{traits::*, HeapProd};
use serialport::*;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/* Внешняя программа типа WSJTX подключается через com0com к порту
и управляет PTT изменяя состояние линии CTS.
При изменении CTS в очередь уходит событи. Оно должно быть обработано
в основном потоке.
 */

pub struct COMPTTDriver {
    thread_stop_flag: Arc<AtomicBool>,
    thread_hahdle: Option<std::thread::JoinHandle<()>>,
    channel: Arc<Mutex<HeapProd<bool>>>,
}

impl Drop for COMPTTDriver {
    fn drop(&mut self) {
        self.stop();
    }
}

impl COMPTTDriver {
    pub fn new(channel: HeapProd<bool>) -> Self {
        Self {
            channel: Arc::new(Mutex::new(channel)),
            thread_stop_flag: Arc::new(AtomicBool::new(false)),
            thread_hahdle: None,
        }
    }

    // нужно вызвать для остановки
    fn stop(&mut self) {
        if let Some(hnd) = self.thread_hahdle.take() {
            self.thread_stop_flag.store(true, Ordering::Relaxed);
            hnd.join().ok();
        }
    }

    // для GUI dropdown выбора порта
    pub fn list_ports() -> Result<Vec<SerialPortInfo>> {
        let mut listed_ports =
            available_ports().map_err(|e| anyhow!("Error listing serial ports {}", e))?;
        listed_ports.sort_by_key(|i| i.port_name.clone());
        Ok(listed_ports)
    }

    pub fn start_comptt(&mut self, com_port: String) -> Result<()> {
        // Stop current stream if running
        self.stop();

        // Настройка UART
        let mut port = serialport::new(com_port, 9600)
            .data_bits(DataBits::Eight)
            .stop_bits(StopBits::One)
            .parity(Parity::None)
            .flow_control(FlowControl::None) // Important: disable RTS/CTS hardware flow if you want manual control
            .open()
            .map_err(|e| anyhow!("Failed to open PTT UART: {}", e))?;

        // Optionally set DTR/RTS high to start
        port.write_request_to_send(true)
            .map_err(|e| anyhow!("Failed to set RTS: {}", e))?;
        /*port.write_data_terminal_ready(true)
        .map_err(|e| anyhow!("Failed to set DTR: {}", e))?;*/

        // Track previous state
        let mut last_cts = port
            .read_clear_to_send()
            .map_err(|e| anyhow!("Failed to read CTS: {}", e))?;
        /*let mut last_dsr = port
        .read_data_set_ready()
        .map_err(|e| anyhow!("Failed to read DSR: {}", e))?;*/
        let channel_clone = self.channel.clone();

        let stop_clone = self.thread_stop_flag.clone();
        let handle = thread::spawn(move || {
            //println!("COM PTT Thread starting loop.");
            let mut channel = channel_clone.try_lock().unwrap();
            while !stop_clone.load(Ordering::Relaxed) {
                // Read current status
                let cts = port.read_clear_to_send().unwrap_or(false); // проверить не true?
                //let dsr = port.read_data_set_ready();

                // Detect CTS change
                if cts != last_cts {
                    //println!("CTS changed: {} -> {}", last_cts, cts);
                    channel.try_push(cts).ok();
                    last_cts = cts;
                }

                // Detect DSR change
                /*if dsr != last_dsr {
                    println!("DSR changed: {} -> {}", last_dsr, dsr);
                    last_dsr = dsr;
                }*/

                // Optional: also log RTS/DTR (you control them, so less need to "detect" change unless external force)
                //let rts = port.read_request_to_send()?; // Reflects what you set
                //let dtr = port.read_data_terminal_ready()?;
                // println!("RTS: {}, DTR: {}", rts, dtr);

                thread::sleep(Duration::from_millis(10)); // Poll every 50ms
            }
        });

        self.thread_hahdle = Some(handle);

        Ok(())
    }
}
