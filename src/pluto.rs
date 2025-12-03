use anyhow::{Result, anyhow};
use industrial_io as iio;
//use ringbuf::{SharedRb, storage::Heap, traits::*, wrap::caching::*};
use ringbuf::{traits::*, HeapProd, HeapCons, };
use rustfft::num_complex::{Complex, Complex32};
use std::process;
use std::{
    any::TypeId,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use yagi::filter::*;

use crate::constants::*;

// драйвер для работы с Плуто
#[derive(Debug)]
pub struct PlutoDriver {
    thread_stop_flag: Arc<AtomicBool>,
    thread_hahdle: Option<std::thread::JoinHandle<()>>,
    tx_channel: Option<iio::Channel>,
    tx_channel_hardwaregain: Option<String>,
    tx_lo_channel: Option<iio::Channel>,
    tx_channel_powerdown: Option<String>,
    rx_channel: Option<iio::Channel>,
    rx_channel_hardwaregain: Option<String>,
    rx_channel_gain_control_mode: Option<String>,
}

impl Drop for PlutoDriver {
    fn drop(&mut self) {
        self.stop(); // Ensure thread is joined when PlutoDriver is dropped
    }
}

impl PlutoDriver {
    pub fn new() -> Self {
        Self {
            thread_stop_flag: Arc::new(AtomicBool::new(false)),
            thread_hahdle: None,
            tx_channel: None,
            tx_channel_hardwaregain: None,
            tx_lo_channel: None,
            tx_channel_powerdown: None,
            rx_channel: None,
            rx_channel_hardwaregain: None,
            rx_channel_gain_control_mode: None,
        }
    }

    // нужно вызвать для остановки драйвера перед созданием нового, если плуто перестал работать
    pub fn stop(&mut self) {
        if let Some(hnd) = self.thread_hahdle.take() {
            self.thread_stop_flag.store(true, Ordering::Relaxed);
            hnd.join().ok(); // не важно была ли паника в потоке?
        }
    }

    // запуск потока обмена данными между плуто и FIFO
    fn start_pluto_thread(
        &mut self,
        mut rx_buf: iio::Buffer,
        mut tx_buf: iio::Buffer,
        rx_channel_i: iio::Channel,
        rx_channel_q: iio::Channel,
        tx_channel_i: iio::Channel,
        tx_channel_q: iio::Channel,
        mut outringbuf: HeapProd<Complex32>,
        mut outringbuf_downstream: HeapProd<Complex32>,
        mut ringbuf_upstream: HeapCons<Complex32>,
    ) {
        if self.thread_hahdle.is_none() {
            let stop_clone = self.thread_stop_flag.clone();

            let handle = thread::spawn(move || {
                // create decimator
                let mut decimator = if let Ok(res) =
                    IirDecimationFilter::<Complex32, f32>::new_default(DECIMFACTOR, 21)
                {
                    res
                } else {
                    println!("Err creation decim");
                    process::exit(1);
                };
                let mut buf_decim = vec![Complex32::new(0.0, 0.0); DECIMFACTOR];
                let mut decim_idx = 0;

                // create interpolator
                let mut interpolator = if let Ok(res) =
                    IirInterpolationFilter::<Complex32, f32>::new_default(DECIMFACTOR, 21)
                {
                    res
                } else {
                    println!("Err creation inerp");
                    process::exit(1);
                };
                let mut buf_interp = vec![Complex32::new(0.0, 0.0); DECIMFACTOR];

                let mut samples_i = [0i16; PLUTOBUFSIZE];
                let mut samples_q = [0i16; PLUTOBUFSIZE];
                let mut tx_samples_idx: usize = 0;

                //println!("Pluto Thread starting txrx loop.");
                while !stop_clone.load(Ordering::Relaxed) {
                    //println!("Pluto RX TX Working...");
                    // ====== send samples to pluto ======
                    loop {
                        // get samples fom FIFO until available
                        let sample = if let Some(s) = ringbuf_upstream.try_pop() {
                            s
                        } else {
                            //thread::sleep(Duration::from_micros(1));
                            break;
                        };

                        // resample from 96 to 576
                        if interpolator.execute(sample, &mut buf_interp).is_err() {
                            println!("tx pluto to 576 interpolation failed!");
                            process::exit(1);
                        };

                        // тут в буфере должно быть 6 семплов
                        for interp_idx in 0..DECIMFACTOR {
                            let sample = buf_interp[interp_idx];
                            let sample_i: i16 = sample.re as i16;
                            let sample_q: i16 = sample.im as i16;
                            samples_i[tx_samples_idx] = sample_i;
                            samples_q[tx_samples_idx] = sample_q;
                            tx_samples_idx += 1;

                            // если буфер полон - отправляем в Pluto
                            if tx_samples_idx == tx_buf.capacity() {
                                // начинаем заполнять промежуточный буфер с начала
                                tx_samples_idx = 0;

                                // перенос в буфер плуто - какая то тупость ((( как бы сразу туда писать минуя временный буфер?
                                let mut idx_i = 0;
                                for txchan_i in tx_buf.channel_iter_mut::<i16>(&tx_channel_i) {
                                    //                        *txchan_i = 0x7ff0;
                                    *txchan_i = samples_i[idx_i];
                                    idx_i += 1;
                                }
                                let mut idx_q = 0;
                                for txchan_q in tx_buf.channel_iter_mut::<i16>(&tx_channel_q) {
                                    //                        *txchan_q = 0;
                                    *txchan_q = samples_q[idx_q];
                                    idx_q += 1;
                                }

                                // пушим буфер в плуто
                                if let Err(_) = tx_buf.push() {
                                    println!("Error buffer push");
                                    thread::sleep(Duration::from_millis(1000));
                                }
                            }
                        }
                    }

                    // ====== receive samples from pluto ======
                    if let Err(_) = rx_buf.refill() {
                        println!("Error buffer refill");
                        thread::sleep(Duration::from_millis(1000));
                    }
                    let mut samples_read_i: usize = 0;
                    for (rxchan_i, rxchan_q) in rx_buf
                        .channel_iter::<i16>(&rx_channel_i)
                        .zip(rx_buf.channel_iter::<i16>(&rx_channel_q))
                    {
                        samples_read_i = samples_read_i + 1;
                        let i_samp = (rxchan_i << 4) as f32 / 32768.0;
                        let q_samp = (rxchan_q << 4) as f32 / 32768.0;
                        let csamp = Complex::new(i_samp, q_samp);
                        // fill decimation buffer
                        buf_decim[decim_idx] = csamp;
                        decim_idx = decim_idx + 1;
                        if decim_idx < DECIMFACTOR {
                            continue;
                        };
                        decim_idx = 0;
                        // actual decimation
                        let sample96 = decimator.execute(&buf_decim);
                        outringbuf.try_push(sample96).ok(); // для FFT
                        outringbuf_downstream.try_push(sample96).ok(); // RX приём SSB
                    }

                    thread::sleep(Duration::from_micros(10));
                }
                rx_buf.cancel();
                rx_channel_i.disable();
                rx_channel_q.disable();
                tx_buf.cancel();
                tx_channel_i.disable();
                tx_channel_q.disable();
                //println!("Pluto RXTX Thread received stop signal. Exiting.");
            });

            self.thread_hahdle = Some(handle);
        }
    }

    pub fn start_pluto(
        &mut self,
        host: &str,
        outringbuf: HeapProd<Complex32>,
        outringbuf_downstream: HeapProd<Complex32>,
        ringbuf_upstream: HeapCons<Complex32>,
    ) -> Result<()> {
        println!("Using PlutoSDR host: {}", host);
        // Открываем контекст плуто
        let ctx = iio::Context::with_backend(iio::Backend::Network(host))
            .map_err(|e| anyhow!("Couldn't open IIO context: {}", e))?;

        // выдаем список доступных IIO устройств в контексте
        let mut trigs = Vec::new();
        if ctx.num_devices() == 0 {
            anyhow::bail!("No devices in the default IIO context");
        } else {
            println!("IIO Devices:");
            for dev in ctx.devices() {
                if dev.is_trigger() {
                    if let Some(id) = dev.id() {
                        trigs.push(id);
                    }
                } else {
                    print!("  {} ", dev.id().unwrap_or_default());
                    print!("[{}]", dev.name().unwrap_or_default());
                    println!(": {} channel(s)", dev.num_channels());
                }
            }

            if !trigs.is_empty() {
                println!("\nTriggers Devices:");
                for s in trigs {
                    println!("  {}", s);
                }
            }
        }

        let phy = ctx
            .find_device("ad9361-phy")
            .ok_or_else(|| anyhow!("No ad9361-phy found in the IIO context"))?;

        // Acquiring AD9361 streaming devices
        let rx_dev = ctx
            .find_device("cf-ad9361-lpc")
            .ok_or_else(|| anyhow!("No cf-ad9361-lpc found in the IIO context"))?;
        let tx_dev = ctx
            .find_device("cf-ad9361-dds-core-lpc")
            .ok_or_else(|| anyhow!("No cf-ad9361-dds-core-lpc found in the IIO context"))?;

        //  finds AD9361 phy IIO configuration 0 channels
        let rx_channel = phy
            .find_input_channel("voltage0")
            .ok_or_else(|| anyhow!("No phy rx voltage0 found in the IIO context"))?;
        self.rx_channel = Some(rx_channel);
        let tx_channel = phy
            .find_output_channel("voltage0")
            .ok_or_else(|| anyhow!("No phy tx voltage0 found in the IIO context"))?;
        self.tx_channel = Some(tx_channel);

        // finds AD9361 local oscillator IIO configuration channels
        let rx_lo_channel = phy
            .find_output_channel("altvoltage0")
            .ok_or_else(|| anyhow!("No phy rxlo altvoltage0 found in the IIO context"))?;
        let tx_lo_channel = phy
            .find_output_channel("altvoltage1")
            .ok_or_else(|| anyhow!("No phy txlo altvoltage1 found in the IIO context"))?;
        self.tx_lo_channel = Some(tx_lo_channel);

        // finds AD9361 misc
        let phy_ensm_mode = phy
            .find_attr("ensm_mode")
            .ok_or_else(|| anyhow!("No phy ensm_mode found in the IIO context"))?;
        let phy_calib_mode = phy
            .find_attr("calib_mode")
            .ok_or_else(|| anyhow!("No phy calib_mode found in the IIO context"))?;

        //  finds attr bandwith & freq
        let rx_channel_rf_bandwidth = self
            .rx_channel
            .as_ref()
            .unwrap()
            .find_attr("rf_bandwidth")
            .ok_or_else(|| anyhow!("No rx rf_bandwidth found in the IIO context"))?;
        let rx_channel_sampling_frequency = self
            .rx_channel
            .as_ref()
            .unwrap()
            .find_attr("sampling_frequency")
            .ok_or_else(|| anyhow!("No rx sampling_frequency found in the IIO context"))?;
        let rx_channel_gain_control_mode = self
            .rx_channel
            .as_ref()
            .unwrap()
            .find_attr("gain_control_mode")
            .ok_or_else(|| anyhow!("No rx gain_control_mode found in the IIO context"))?;
        self.rx_channel_gain_control_mode = Some(rx_channel_gain_control_mode);
        let rx_channel_hardwaregain = self
            .rx_channel
            .as_ref()
            .unwrap()
            .find_attr("hardwaregain")
            .ok_or_else(|| anyhow!("No rx hardwaregain found in the IIO context"))?;
        self.rx_channel_hardwaregain = Some(rx_channel_hardwaregain);
        // basic AGC
        self.set_rx_channel_gain_control_mode(AGCmode::SLOWATTACK)?;
        /*rx_channel
        .attr_write_str(&rx_channel_gain_control_mode, "slow_attack")
        .map_err(|e| anyhow!("Err set AGC slow_attack {}", e))?;*/

        let tx_channel_rf_bandwidth = self
            .tx_channel
            .as_ref()
            .unwrap()
            .find_attr("rf_bandwidth")
            .ok_or_else(|| anyhow!("No tx rf_bandwidth found in the IIO context"))?;
        let tx_channel_sampling_frequency = self
            .tx_channel
            .as_ref()
            .unwrap()
            .find_attr("sampling_frequency")
            .ok_or_else(|| anyhow!("No tx sampling_frequency found in the IIO context"))?;
        // tx gain & powerdown
        let tx_channel_hardwaregain = self
            .tx_channel
            .as_ref()
            .unwrap()
            .find_attr("hardwaregain")
            .ok_or_else(|| anyhow!("No tx hardwaregain found in the IIO context"))?;
        self.tx_channel_hardwaregain = Some(tx_channel_hardwaregain);

        let tx_channel_powerdown = self
            .tx_lo_channel
            .as_ref()
            .unwrap()
            .find_attr("powerdown")
            .ok_or_else(|| anyhow!("No tx powerdown found in the IIO context"))?;
        self.tx_channel_powerdown = Some(tx_channel_powerdown);

        // prepare phy
        phy.attr_write_str(&phy_ensm_mode, "fdd")
            .map_err(|e| anyhow!("Err ensm_mode {}", e))?;
        phy.attr_write_str(&phy_calib_mode, "manual_tx_quad")
            .map_err(|e| anyhow!("Err manual_tx_quad {}", e))?;

        // powering down transmitter for setup time - не помогает (((
        self.set_tx_powerdown(true)?;
        /*self.tx_lo_channel
        .as_ref()
        .unwrap()
        .attr_write_int(&tx_channel_powerdown, 1)
        .map_err(|e| anyhow!("Err powerdown {}", e))?;*/
        // attenuation tx low
        self.set_tx_hardware_gain(TxGain::MIN)?;

        // установка полосы пропускания и частоты дискретизации RX/TX - для начала высокая частота
        self.rx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(&rx_channel_rf_bandwidth, BANDWIDTH)
            .map_err(|e| anyhow!("Err rx rf_bandwidth write {}", e))?;
        self.rx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(&rx_channel_sampling_frequency, SAMPLING_FREQ)
            .map_err(|e| anyhow!("Err rx sampling_frequency write {}", e))?;
        self.tx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(&tx_channel_rf_bandwidth, BANDWIDTH)
            .map_err(|e| anyhow!("Err tx rf_bandwidth write {}", e))?;
        self.tx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(&tx_channel_sampling_frequency, SAMPLING_FREQ)
            .map_err(|e| anyhow!("Err tx sampling_frequency write {}", e))?;

        // установка частоты RX/TX
        let rx_lo_channel_frequency = rx_lo_channel
            .find_attr("frequency")
            .ok_or_else(|| anyhow!("No rx_lo frequency found in the IIO context"))?;
        let tx_lo_channel_frequency = self
            .tx_lo_channel
            .as_ref()
            .unwrap()
            .find_attr("frequency")
            .ok_or_else(|| anyhow!("No tx_lo frequency found in the IIO context"))?;
        rx_lo_channel
            .attr_write_int(&rx_lo_channel_frequency, RF_RX_FREQ)
            .map_err(|e| anyhow!("Err rx_lo_channel_frequency write {}", e))?;
        //thread::sleep(Duration::from_millis(100));
        self.tx_lo_channel
            .as_ref()
            .unwrap()
            .attr_write_int(&tx_lo_channel_frequency, RF_TX_FREQ)
            .map_err(|e| anyhow!("Err tx_lo_channel_frequency write {}", e))?;
        //thread::sleep(Duration::from_millis(100));

        // start ----------------------------------- set bb rate to 576 khz -----------------------------
        //  finds AD9361 phy IIO configuration out channel
        let out_channel = phy
            .find_input_channel("out")
            .ok_or_else(|| anyhow!("No phy out found in the IIO context"))?;
        //  finds attr voltage_filter_fir_en
        let out_channel_voltage_filter_fir_en = out_channel
            .find_attr("voltage_filter_fir_en")
            .ok_or_else(|| anyhow!("No voltage_filter_fir_en found in the IIO context"))?;
        // disable fir
        out_channel
            .attr_write_bool(&out_channel_voltage_filter_fir_en, false)
            .map_err(|e| anyhow!("Err voltage_filter_fir_en write false {}", e))?;

        let mut fir_buffer = [0u8; FIR_BUF_SIZE]; // buffer for FIR definition string
        let mut pos = 0; // Current write position

        let to_write = format!(
            "RX 3 GAIN -6 DEC {}\nTX 3 GAIN 0 INT {}\n",
            FIR_DECIMATION, FIR_DECIMATION
        );
        let bytes = to_write.as_bytes();
        fir_buffer[pos..pos + bytes.len()].copy_from_slice(bytes);
        pos += bytes.len();

        for i in 0..FIR_SIZE {
            let to_write = format!("{},{}\n", FIR_128_4[i], FIR_128_4[i]);
            let bytes = to_write.as_bytes();
            fir_buffer[pos..pos + bytes.len()].copy_from_slice(bytes);
            pos += bytes.len();
        }

        let to_write = format!("\n");
        let bytes = to_write.as_bytes();
        fir_buffer[pos..pos + bytes.len()].copy_from_slice(bytes);
        pos += bytes.len();

        //  finds attr filter_fir_config
        let filter_fir_config = phy
            .find_attr("filter_fir_config")
            .ok_or_else(|| anyhow!("No filter_fir_config found in the IIO context"))?;
        //  прописать фильтр
        phy.attr_write_raw(&filter_fir_config, &fir_buffer, pos)
            .map_err(|e| anyhow!("Err filter_fir_config write raw {}", e))?;
        // enable fir
        out_channel
            .attr_write_bool(&out_channel_voltage_filter_fir_en, true)
            .map_err(|e| anyhow!("Err voltage_filter_fir_en write true {}", e))?;
        // set BB sampling freq
        self.rx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(&rx_channel_sampling_frequency, SAMPLING_FREQ_BB)
            .map_err(|e| anyhow!("Err rx sampling_frequency write {}", e))?;
        self.tx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(&tx_channel_sampling_frequency, SAMPLING_FREQ_BB)
            .map_err(|e| anyhow!("Err tx sampling_frequency write {}", e))?;
        // end   ----------------------------------- set bb rate to 576 khz -----------------------------

        // поиск каналов I/Q
        let rx_channel_i = rx_dev
            .find_input_channel("voltage0")
            .ok_or_else(|| anyhow!("No rx_dev rx voltage0 found in the IIO context"))?;
        let rx_channel_q = rx_dev
            .find_input_channel("voltage1")
            .ok_or_else(|| anyhow!("No rx_dev rx voltage1 found in the IIO context"))?;
        let tx_channel_i = tx_dev
            .find_output_channel("voltage0")
            .ok_or_else(|| anyhow!("No tx_dev tx voltage0 found in the IIO context"))?;
        let tx_channel_q = tx_dev
            .find_output_channel("voltage1")
            .ok_or_else(|| anyhow!("No tx_dev tx voltage1 found in the IIO context"))?;

        // запрещение работы всех каналов I/Q - не помогло (((
        for chan in rx_dev.channels() {
            chan.disable();
        }
        for chan in tx_dev.channels() {
            chan.disable();
        }
        // разрешение работы каналов I/Q
        let mut nchan = 0;
        for chan in rx_dev.channels() {
            if chan.type_of() == Some(TypeId::of::<i16>())
                && (chan.id() == Some("voltage0".to_string())
                    || chan.id() == Some("voltage1".to_string()))
            {
                nchan += 1;
                chan.enable();
            }
        }
        if nchan == 0 {
            anyhow::bail!("Couldn't find any signed 16-bit channels to capture.");
        }
        println!("RX channels enabled {nchan}.");

        nchan = 0;
        for chan in tx_dev.channels() {
            if chan.type_of() == Some(TypeId::of::<i16>())
                && (chan.id() == Some("voltage0".to_string())
                    || chan.id() == Some("voltage1".to_string()))
            {
                nchan += 1;
                chan.enable();
            }
        }
        if nchan == 0 {
            anyhow::bail!("Couldn't find any signed 16-bit channels to transmit.");
        }
        println!("TX channels enabled {nchan}.");

        // Allocate kernel buffer - не помогло (((
        rx_dev
            .set_num_kernel_buffers(KERNEL_BUFFERS)
            .map_err(|e| anyhow!("Err rx set kernel bufs {}", e))?;
        tx_dev
            .set_num_kernel_buffers(KERNEL_BUFFERS)
            .map_err(|e| anyhow!("Err rx set kernel bufs {}", e))?;

        // Creating non-cyclic IIO buffers
        let rx_buf = rx_dev
            .create_buffer(PLUTOBUFSIZE, false)
            .map_err(|e| anyhow!("Unable to create rx buffer: {}", e))?;
        let tx_buf = tx_dev
            .create_buffer(PLUTOBUFSIZE, false)
            .map_err(|e| anyhow!("Unable to create tx buffer: {}", e))?;
        /*
                let decim_rx = rx_dev
                    .reg_read(0xC1200000)
                    .map_err(|e| anyhow!("Err rx readreg {}", e))?;
                println!("RX Decim: {decim_rx}.");
        */
        let underflow = rx_dev
            .reg_read(0x80000088)
            .map_err(|e| anyhow!("Err rx readreg underflow {}", e))?;
        rx_dev
            .reg_write(0x80000088, underflow)
            .map_err(|e| anyhow!("Err rx writing underflow {}", e))?;

        // запуск потока
        self.start_pluto_thread(
            rx_buf,
            tx_buf,
            rx_channel_i,
            rx_channel_q,
            tx_channel_i,
            tx_channel_q,
            outringbuf,
            outringbuf_downstream,
            ringbuf_upstream,
        );

        // настройка передачи
        phy.attr_write_str(&phy_calib_mode, "rf_dc_offs")
            .map_err(|e| anyhow!("Err rf_dc_offs calib {}", e))?;
        // без ручной калибровки на работает передача на плуто+
        phy.attr_write_str(&phy_calib_mode, "tx_quad")
            .map_err(|e| anyhow!("Err TX Quad calib {}", e))?;
        thread::sleep(Duration::from_millis(100));
        phy.attr_write_str(&phy_calib_mode, "auto")
            .map_err(|e| anyhow!("Err auto calib {}", e))?;
        // powering up transmitter
        /*self.tx_lo_channel
        .as_ref()
        .unwrap()
        .attr_write_int(&tx_channel_powerdown, 0)
        .map_err(|e| anyhow!("Err powerup {}", e))?;*/
        // attenuation tx
        self.set_tx_hardware_gain(TxGain(-40))?;

        Ok(())
    }

    // включение и отключение TX LO
    pub fn set_tx_powerdown(&mut self, down: bool) -> Result<()> {
        if self.tx_channel_powerdown.is_none() {
            anyhow::bail!("Hardware powerdown tx not init");
        };
        let val = if down { 1 } else { 0 };
        self.tx_lo_channel
            .as_ref()
            .unwrap()
            .attr_write_int(self.tx_channel_powerdown.as_ref().unwrap(), val)
            .map_err(|e| anyhow!("Err set LO powerdown {}", e))?;
        Ok(())
    }

    // установка мощности передачи для режима PTT 0..-40 db
    pub fn set_tx_hardware_gain(&mut self, gain: TxGain) -> Result<()> {
        if self.tx_channel_hardwaregain.is_none() {
            anyhow::bail!("Hardware gain tx not init");
        };
        self.tx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(self.tx_channel_hardwaregain.as_ref().unwrap(), gain.into())
            .map_err(|e| anyhow!("Err set tx hwgain {}", e))?;
        Ok(())
    }

    // установка усиления приема 1..73 db
    pub fn set_rx_hardware_gain(&mut self, gain: RxGain) -> Result<()> {
        if self.rx_channel_hardwaregain.is_none() {
            anyhow::bail!("Hardware gain rx not init");
        };
        self.rx_channel
            .as_ref()
            .unwrap()
            .attr_write_int(self.rx_channel_hardwaregain.as_ref().unwrap(), gain.into())
            .map_err(|e| anyhow!("Err set rx hwgain {}", e))?;
        Ok(())
    }

    // установка AGC типа
    pub fn set_rx_channel_gain_control_mode(&mut self, mode: AGCmode) -> Result<()> {
        if self.rx_channel_hardwaregain.is_none() {
            anyhow::bail!("Hardware gain rx not init");
        };
        let raw_mode = String::try_from(mode).unwrap();
        self.rx_channel
            .as_ref()
            .unwrap()
            .attr_write_str(
                self.rx_channel_gain_control_mode.as_ref().unwrap(),
                &raw_mode,
            )
            .map_err(|e| anyhow!("Err set rx AGC mode {}", e))?;
        Ok(())
    }
}

// значения для AGC
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AGCmode {
    MANUAL,
    FASTATTACK,
    SLOWATTACK,
    HYBRID,
}

impl AGCmode {
    pub const ALL: &'static [AGCmode] = &[
        AGCmode::FASTATTACK,
        AGCmode::SLOWATTACK,
        AGCmode::MANUAL,
        AGCmode::HYBRID,
    ];
}

impl TryFrom<AGCmode> for String {
    type Error = ();

    fn try_from(val: AGCmode) -> Result<Self, Self::Error> {
        match val {
            AGCmode::FASTATTACK => Ok("fast_attack".to_string()),
            AGCmode::SLOWATTACK => Ok("slow_attack".to_string()),
            AGCmode::MANUAL => Ok("manual".to_string()),
            AGCmode::HYBRID => Ok("hybrid".to_string()),
        }
    }
}

// усиление приёма
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RxGain(i64);

impl RxGain {
    pub const MAX: RxGain = RxGain(1);
    pub const MIN: RxGain = RxGain(73);
}

impl Default for RxGain {
    fn default() -> Self {
        RxGain(1)
    }
}

impl TryFrom<i64> for RxGain {
    type Error = ();

    fn try_from(val: i64) -> Result<Self, Self::Error> {
        if val >= 1 && val <= 73 {
            Ok(RxGain(val))
        } else {
            Err(())
        }
    }
}

impl From<RxGain> for i64 {
    fn from(val: RxGain) -> i64 {
        val.0
    }
}

// усиление передачи
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TxGain(i64);

impl TxGain {
    pub const MAX: TxGain = TxGain(0);
    pub const MIN: TxGain = TxGain(-40);
}

impl Default for TxGain {
    fn default() -> Self {
        TxGain(-40)
    }
}

impl TryFrom<i64> for TxGain {
    type Error = ();

    fn try_from(val: i64) -> Result<Self, Self::Error> {
        if val >= -40 && val <= 0 {
            Ok(TxGain(val))
        } else {
            Err(())
        }
    }
}

impl From<TxGain> for i64 {
    fn from(val: TxGain) -> i64 {
        val.0
    }
}

// расстройка передачи
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct XIT(i64);

impl XIT {
    pub const MAX: XIT = XIT(10000);
    pub const MIN: XIT = XIT(-10000);
}

impl Default for XIT {
    fn default() -> Self {
        XIT(-40)
    }
}

impl TryFrom<i64> for XIT {
    type Error = ();

    fn try_from(val: i64) -> Result<Self, Self::Error> {
        if val >= -10000 && val <= 10000 {
            Ok(XIT(val))
        } else {
            Err(())
        }
    }
}

impl From<XIT> for i64 {
    fn from(val: XIT) -> i64 {
        val.0
    }
}
