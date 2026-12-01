#![allow(dead_code)]

/// GPIO pin assignments for the Pocket Radio hardware.
pub const HEADPHONE_DETECT: u8 = 3; // IO0
pub const HEADPHONE_DETECT_ACTIVE_LEVEL: u8 = 0;

pub const BATTERY_ADC: u8 = 3; // IO3
pub const MW_SW: u8 = 4; // IO4
pub const MW_SW_ACTIVE_LEVEL: u8 = 0;
pub const SCL: u8 = 6; // IO6
pub const SDA: u8 = 7; // IO7
pub const AUDIO_SEL: u8 = 8; // IO8
pub const AUDIO_SEL_HEADPHONE_ACTIVE_LEVEL: u8 = 1;
pub const ENCODER_PINA: u8 = 20; // IO20/RXD0
pub const ENCODER_PINB: u8 = 21; // IO21/TXD0
pub const ENCODER_SW: u8 = 5; // IO5
pub const SW2: u8 = 9; // IO9
                       // pub const SW3: u8 = 3; // IO3
pub const RADIO_INT: u8 = 10; // IO1
                              // pub const RADIO_RST: u8 = 10; // IO10
pub const RADIO_RST_ACTIVE_LEVEL: u8 = 0;
