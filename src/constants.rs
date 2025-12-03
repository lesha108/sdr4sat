// основные константы проекта

pub const RING_BUFFER_SIZE: usize = 1024 * 4; // fft * 4

// константы для FFT GUI
pub const NLBUFSAMPLES: usize = 7; // количесво семплов усреднения между последовательными FFT
pub const NLSAMPLES: usize = 200; // количесво семплов усреднения в одном FFT
pub const FFTAVGSAMPLES: usize = 3;
pub const FFTSIZE: usize = 1024;
pub const IFSAMPLERATE: usize = 96000;

// константы аудиодрайвера
pub const SAMPLE_RATE: u32 = 48000;
pub const CHANNELS: u16 = 2; // stereo
pub const BUFFER_CAPACITY: usize = 4096; // must be power of 2 for ringbuf

// настройки Pluto
pub const BANDWIDTH: i64 = 200_000; // эта полоса для работы, может по факту нужно уже сделать
pub const SAMPLING_FREQ: i64 = 3_000_000; // этот рейт для настройки до момента установки плуто FIR
pub const SAMPLING_FREQ_BB: i64 = 576_000; // этот рейт для работы 
pub const RF_RX_FREQ: i64 = 435_640_000; // центральная частота приёма спутника ДОСААФ-85
pub const RF_TX_FREQ: i64 = 145_965_000; // центральная частота передачи на спутник +-30 кГц 
//pub const PLUTOBUFSIZE: usize = SAMPLING_FREQ_BB as usize / 10;
pub const PLUTOBUFSIZE: usize = SAMPLING_FREQ_BB as usize / 100;
pub const KERNEL_BUFFERS: u32 = 8;
pub const DECIMFACTOR: usize = 6; // resampling rate (output/input) 576/96

// этот фильтр Pluto взят из исходников analog. Нужно установить для работы на низкой частоте BB
pub const FIR_BUF_SIZE: usize = 8192;
pub const FIR_DECIMATION: usize = 4;
pub const FIR_SIZE: usize = 128;
pub const FIR_128_4: [i16; FIR_SIZE] = [
    -15, -27, -23, -6, 17, 33, 31, 9, -23, -47, -45, -13, 34, 69, 67, 21, -49, -102, -99, -32, 69,
    146, 143, 48, -96, -204, -200, -69, 129, 278, 275, 97, -170, -372, -371, -135, 222, 494, 497,
    187, -288, -654, -665, -258, 376, 875, 902, 363, -500, -1201, -1265, -530, 699, 1748, 1906,
    845, -1089, -2922, -3424, -1697, 2326, 7714, 12821, 15921, 15921, 12821, 7714, 2326, -1697,
    -3424, -2922, -1089, 845, 1906, 1748, 699, -530, -1265, -1201, -500, 363, 902, 875, 376, -258,
    -665, -654, -288, 187, 497, 494, 222, -135, -371, -372, -170, 97, 275, 278, 129, -69, -200,
    -204, -96, 48, 143, 146, 69, -32, -99, -102, -49, 21, 67, 69, 34, -13, -45, -47, -23, 9, 31,
    33, 17, -6, -23, -27, -15,
];

// tx rx constants 
//pub const IF2FREQUENCY: u32 = 3000; // вторая промежуточная частота для формирования USB сигнала
//pub const IF2FREQUENCY: u32 = 5640; // вторая промежуточная частота для формирования LSB сигнала
pub const IF2FREQUENCY: u32 = 6000; // вторая промежуточная частота для формирования LSB сигнала
pub const TESTTONE: u32 = 800; // частота тестового тона для проверки передачи
pub const MODINDEX: f32 = 0.99; // индекс модуляции SSB
pub const INTERPFACTOR: usize = 2; // resampling rate (output/input) 96/48


