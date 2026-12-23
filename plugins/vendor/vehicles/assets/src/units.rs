//! The units the files are written in, and the only place they are turned into
//! the simulation's.
//!
//! | Quantity | In a file | In the simulation |
//! |---|---|---|
//! | engine speed | rpm | rad/s |
//! | tire and steering angles | degrees, degrees/s | radians, radians/s |
//! | lengths, travel, sizes | m (editors may show mm) | m |
//! | mass, torque, force | kg, N·m, N | the same |
//!
//! Power is not written: it follows from the torque curve.

/// rad/s.
pub fn from_rpm(rpm: f64) -> f32 {
    vehicles_sim::engine::from_rpm(rpm as f32)
}

/// Radians (or radians per second).
pub fn from_degrees(degrees: f64) -> f32 {
    (degrees as f32).to_radians()
}

/// The power of `torque` N·m at `rpm`, kW.
pub fn kilowatts(torque: f64, rpm: f64) -> f64 {
    torque * rpm * std::f64::consts::TAU / 60_000.0
}

/// The same in metric horsepower.
pub fn horsepower(torque: f64, rpm: f64) -> f64 {
    kilowatts(torque, rpm) / 0.735_498_75
}

/// Metres in millimetres, for what is shown or said.
pub fn millimetres(metres: f64) -> f64 {
    metres * 1000.0
}
