use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SDRState {
    #[serde(default = "default_pluto_ip")]
    pub plutoip: String, // адрес плуто
    pub audio_rx: String, // название аудиоканала динамиков
    pub audio_tx: String, // название аудиоканала микрофона
    pub audio_keepalive: String, // название аудиоканала поддержки
    pub rx_gain: i64, // усиление приёма в плуто
    pub tx_gain: i64, // усиление передачи в плуто
    pub xit: i64, // рсстройка частоты между приёмом и передачей
    pub omnirig_port: String, // ком порт подключения к com0com до омннириг
    pub comptt_port: String, // ком порт подключения к com0com до WSJTX
}

fn default_pluto_ip() -> String {
    "192.168.5.10".to_string()
}