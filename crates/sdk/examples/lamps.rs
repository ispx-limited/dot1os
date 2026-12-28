//! The example of docs/managers.md, which is checked to be the same.

use dot1os_sdk::{Bus, Number, Object, Text, object};

object! {
    /// What somebody asks for, and what it is at first.
    pub config struct Lamp in "Device.X_02D105_Lamps.Lamp.{i}." by Name {
        Name: Text<16> = "",
        Brightness: Number<0, 100> = "50",
    }
}
object! {
    /// What the manager says.
    pub status struct LampState in "Device.X_02D105_Lamps.Lamp.{i}." { Heat: Option<u32> }
}

fn main() -> std::io::Result<()> {
    let defs = [Lamp::defs(), LampState::defs()].concat();
    let mut bus = Bus::<()>::open(defs, &["Device.X_02D105_Lamps."], || {})?;
    loop {
        for (row, lamp) in Lamp::all(&bus.values) {
            // Here a real one would set the light to lamp.Brightness.
            bus.say(&row, &LampState { Heat: Some(20 + lamp.Brightness.0 as u32 / 2) })?;
        }
        bus.next(std::time::Duration::from_secs(10))?;
    }
}
