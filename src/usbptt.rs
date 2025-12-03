use hidapi::{HidApi, HidDevice};
use std::process;

/* -----------------------------------------------------------------------
Поодерживается USB HID реле dcttech Красная плата с двумя реле c aliexpress
с эмулятором USB на atmel контроллере.
--------------------------------------------------------------------------*/

// usb реле www.dcttech.com
const VID: u16 = 0x16c0;
const PID: u16 = 0x05df;

pub struct USBPTT {
    device: Option<HidDevice>,
    name: Option<String>,
}

impl USBPTT {
    pub fn new() -> Self {
        let api = if let Ok(a) = HidApi::new() {
            a
        } else {
            println!("HidApi init failed");
            process::exit(1);
        };

        let mut relay_found = false;
        let mut relay_name: Option<String> = None;
        for device in api.device_list() {
            if device.vendor_id() == VID && device.product_id() == PID {
                println!(
                    "USBRelay VID: {:04x}, PID: {:04x}, Serial: {:?}, Manufacturer: {:?}, Product: {:?}",
                    device.vendor_id(),
                    device.product_id(),
                    device.serial_number(),
                    device.manufacturer_string(),
                    device.product_string()
                );
                let name = device.product_string().unwrap();
                relay_name = Some(name.to_string());
                relay_found = true;
                break;
            }
        }
        if relay_found {
            let device = if let Ok(d) = api.open(VID, PID) {
                d
            } else {
                println!("HidApi open dev failed");
                process::exit(1);
            };
            Self {
                device: Some(device),
                name: relay_name,
            }
        } else {
            println!("USBRelay not found");
            Self {
                device: None,
                name: None,
            }
        }
    }

    pub fn ptt_address(&mut self) -> String {
        if self.name.is_some() {
            let addr = self.name.as_ref().unwrap();
            addr.to_owned()
        } else {
            "Relay not found".to_string()
        }
    }

    pub fn ptt_on(&mut self) {
        if self.device.is_some() {
            let cmd_on = [0x00, 0xff, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
            self.device
                .as_ref()
                .unwrap()
                .send_feature_report(&cmd_on)
                .ok();
        }
    }
    pub fn ptt_off(&mut self) {
        if self.device.is_some() {
            let cmd_on = [0x00, 0xfd, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
            self.device
                .as_ref()
                .unwrap()
                .send_feature_report(&cmd_on)
                .ok();
        }
    }
}
