use std::sync::atomic::{AtomicI32, Ordering};

use esp_idf_svc::{
    hal::gpio::{Input, InputPin, InterruptType, PinDriver, Pull},
    sys::{
        esp, esp_sleep_enable_gpio_wakeup, esp_timer_get_time, gpio_get_level,
        gpio_int_type_t_GPIO_INTR_HIGH_LEVEL, gpio_int_type_t_GPIO_INTR_LOW_LEVEL,
        gpio_intr_enable, gpio_wakeup_enable, EspError,
    },
};

use crate::state::{Cmd, CmdSender};

const DEBOUNCE_US: i64 = 3_000;
const ACCELERATION_TABLE: [(i64, i32); 3] = [(15_000, 4), (40_000, 2), (i64::MAX, 1)];
const TRANSITIONS: [i8; 16] = [0, 1, -1, 0, -1, 0, 0, 1, 1, 0, 0, -1, 0, -1, 1, 0];

static PENDING_STEPS: AtomicI32 = AtomicI32::new(0);
static mut DECODER: Decoder = Decoder::new(0, false);

pub trait EncoderContext {
    type Error;

    fn on_turn(&mut self, steps: i32) -> Result<(), Self::Error>;
}

pub struct VolumeControl {
    commands: CmdSender,
}

impl VolumeControl {
    pub fn new(commands: CmdSender) -> Self {
        Self { commands }
    }
}

impl EncoderContext for VolumeControl {
    type Error = std::sync::mpsc::SendError<Cmd>;

    fn on_turn(&mut self, steps: i32) -> Result<(), Self::Error> {
        self.commands.send(Cmd::AdjustVolume(steps))
    }
}

pub struct Encoder<'d, C> {
    _pin_a: PinDriver<'d, Input>,
    _pin_b: PinDriver<'d, Input>,
    context: C,
}

impl<'d, C: EncoderContext> Encoder<'d, C> {
    pub fn new<A: InputPin + 'd, B: InputPin + 'd>(
        pin_a: A,
        pin_b: B,
        pullup: bool,
        half_step: bool,
        context: C,
    ) -> Result<Self, EspError> {
        let pin_a_id = pin_a.pin();
        let pin_b_id = pin_b.pin();
        let pull = if pullup { Pull::Up } else { Pull::Floating };
        let mut pin_a = PinDriver::input(pin_a, pull)?;
        let mut pin_b = PinDriver::input(pin_b, pull)?;
        pin_a.set_interrupt_type(InterruptType::AnyEdge)?;
        pin_b.set_interrupt_type(InterruptType::AnyEdge)?;

        unsafe {
            DECODER = Decoder::new(read_state(pin_a_id, pin_b_id), half_step);
        }
        configure_wakeup(pin_a_id)?;
        configure_wakeup(pin_b_id)?;
        esp!(unsafe { esp_sleep_enable_gpio_wakeup() })?;

        unsafe {
            pin_a.subscribe(move || on_edge(pin_a_id, pin_a_id, pin_b_id))?;
            pin_b.subscribe(move || on_edge(pin_b_id, pin_a_id, pin_b_id))?;
        }
        pin_a.enable_interrupt()?;
        pin_b.enable_interrupt()?;

        Ok(Self {
            _pin_a: pin_a,
            _pin_b: pin_b,
            context,
        })
    }

    pub fn poll(&mut self) -> Result<(), C::Error> {
        let steps = PENDING_STEPS.swap(0, Ordering::AcqRel);
        if steps != 0 {
            self.context.on_turn(steps)?;
        }
        Ok(())
    }
}

struct Decoder {
    previous: u8,
    transition_count: i8,
    detent_transitions: i8,
    last_detent_us: Option<i64>,
}

impl Decoder {
    const fn new(previous: u8, half_step: bool) -> Self {
        Self {
            previous,
            transition_count: 0,
            detent_transitions: if half_step { 2 } else { 4 },
            last_detent_us: None,
        }
    }

    fn update(&mut self, current: u8, now_us: i64) {
        let transition = TRANSITIONS[((self.previous << 2) | current) as usize];
        self.previous = current;
        self.transition_count += transition;

        if self.transition_count.abs() < self.detent_transitions {
            return;
        }

        let direction = i32::from(self.transition_count.signum());
        self.transition_count = 0;
        let multiplier = match self.last_detent_us {
            Some(last_us) => {
                let elapsed_us = now_us.saturating_sub(last_us);
                if elapsed_us < DEBOUNCE_US {
                    return;
                }
                acceleration(elapsed_us)
            }
            None => 1,
        };
        self.last_detent_us = Some(now_us);
        PENDING_STEPS.fetch_add(direction * multiplier, Ordering::Relaxed);
    }
}

const fn acceleration(elapsed_us: i64) -> i32 {
    let mut index = 0;
    while index < ACCELERATION_TABLE.len() {
        let (threshold_us, multiplier) = ACCELERATION_TABLE[index];
        if elapsed_us < threshold_us {
            return multiplier;
        }
        index += 1;
    }
    1
}

fn read_state(pin_a: u8, pin_b: u8) -> u8 {
    unsafe { ((gpio_get_level(pin_a as _) as u8) << 1) | gpio_get_level(pin_b as _) as u8 }
}

fn configure_wakeup(pin: u8) -> Result<(), EspError> {
    let level = unsafe { gpio_get_level(pin as _) };
    esp!(unsafe {
        gpio_wakeup_enable(
            pin as _,
            if level == 0 {
                gpio_int_type_t_GPIO_INTR_HIGH_LEVEL
            } else {
                gpio_int_type_t_GPIO_INTR_LOW_LEVEL
            },
        )
    })
}

fn on_edge(triggered_pin: u8, pin_a: u8, pin_b: u8) {
    let now_us = unsafe { esp_timer_get_time() };
    let state = read_state(pin_a, pin_b);
    unsafe {
        // Both callbacks run in the GPIO ISR; initialization completes before interrupts are enabled.
        (*core::ptr::addr_of_mut!(DECODER)).update(state, now_us);
        let _ = configure_wakeup(pin_a);
        let _ = configure_wakeup(pin_b);
        // PinDriver disables the triggered pin before invoking its callback.
        gpio_intr_enable(triggered_pin as _);
    }
}
