//! TR-181 `Device.LEDs.` data model objects.

use dot1os_sdk::{Def, Hex, Number, Object, Place, Text, choice, object};

pub const LEDS: &str = "Device.LEDs.";
pub const LED_TABLE: &str = "Device.LEDs.LED.";

choice!(
    /// Runtime state of one LED.
    Status { Disabled, InUse, Controlled, Error }
);

choice!(
    /// Physical face of the enclosure where the LED is mounted.
    Location { Front, Back, Left, Right, Top, Bottom }
);

object! {
    /// Global brightness ceiling across all LEDs.
    pub config struct Global in "Device.LEDs." {
        BrightnessLimiter: Number<0, 100> = "100",
    }
}

object! {
    /// Writable settings for one LED.
    pub config struct Led in "Device.LEDs.LED.{i}." by Alias {
        Alias: Place = "",
        Enable: bool = "true",
        Name: Text<64> = "",
        CyclePeriodRepetitions: Number<-1, 2147483647> = "0",
        BrightnessLimiter: Number<0, 100> = "100",
        /// Default behavior when no cycle is running (`none`, `default-on`, `wan`, `wifi`, `wps`, `mesh`, `voice`, `voice-fault`, `netdev:<iface>`, or a kernel trigger).
        DefaultTrigger as "X_ISPX-CO_Trigger": Text<64> = "",
    }
}

object! {
    /// Reported state of one LED.
    pub status struct LedState in "Device.LEDs.LED.{i}." {
        Status: Status,
        Reason: Text<255>,
        ControllingPeripheral: Text<64>,
        Location: Option<Location>,
        RelativeXPosition: u32,
        RelativeYPosition: u32,
        MaxBrightness: u32,
    }
}

object! {
    /// Active cycle step when `Status` is `Controlled`.
    pub status struct CurrentCycle in "Device.LEDs.LED.{i}.CurrentCycleElement." {
        CycleElementReference: Text<256>,
        Color: Hex<3>,
        Duration: u32,
    }
}

object! {
    /// One step of an LED blink or color cycle.
    pub config struct CycleElement in "Device.LEDs.LED.{i}.CycleElement.{i}." by Alias {
        Alias: Text<64> = "",
        Enable: bool = "true",
        Order: Number<1, 2147483647> = "1",
        Color: Hex<3> = "ffffff",
        Duration: u32 = "500",
        FadeInterval: u32 = "0",
        Brightness: Number<0, 100> = "100",
    }
}

object! {
    pub view struct IpInterface in "Device.IP.Interface.{i}." {
        Alias: Text<64>,
        Status: Text<32>,
    }
}

object! {
    pub view struct EthInterface in "Device.Ethernet.Interface.{i}." {
        Name: Text<16>,
        Status: Text<32>,
    }
}

object! {
    pub view struct WifiRadio in "Device.WiFi.Radio.{i}." {
        Status: Text<32>,
    }
}

object! {
    pub view struct SipClient in "Device.Services.VoiceService.{i}.SIP.Client.{i}." {
        Enable: bool,
        Status: Text<32>,
    }
}

pub fn defs() -> Vec<Def> {
    [Global::defs(), Led::defs(), LedState::defs(), CurrentCycle::defs(), CycleElement::defs()].concat()
}
