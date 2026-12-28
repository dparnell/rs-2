//! The texts mciSendString and mciGetErrorString return.

use alloc::format;
use alloc::string::String;

use crate::*;

pub fn mode_name(m: u32) -> &'static str {
    match m {
        524 => "not ready",
        525 => "stopped",
        526 => "playing",
        527 => "recording",
        528 => "seeking",
        529 => "paused",
        530 => "open",
        _ => "",
    }
}

pub fn time_format_name(f: u32) -> &'static str {
    match f {
        FORMAT_MS => "milliseconds",
        FORMAT_HMS => "hms",
        FORMAT_MSF => "msf",
        FORMAT_FRAMES => "frames",
        4 => "smpte 24",
        5 => "smpte 25",
        6 => "smpte 30",
        7 => "smpte 30 drop",
        FORMAT_BYTES => "bytes",
        FORMAT_SAMPLES => "samples",
        FORMAT_TMSF => "tmsf",
        FORMAT_SONGPTR => "song pointer",
        _ => "",
    }
}

/// MCI_DEVTYPE_*'s names.
pub fn type_name(t: u32) -> &'static str {
    match t {
        513 => "vcr",
        514 => "videodisc",
        515 => "overlay",
        516 => "cdaudio",
        517 => "dat",
        518 => "scanner",
        519 => "animation",
        520 => "digitalvideo",
        521 => "other",
        522 => "waveaudio",
        523 => "sequencer",
        _ => "",
    }
}

/// A time in a packed format, as "mm:ss:ff" or "tt:mm:ss:ff".
fn time(v: u32, tf: u32) -> String {
    let b = v.to_le_bytes();
    match tf {
        FORMAT_MSF | FORMAT_HMS => format!("{:02}:{:02}:{:02}", b[0], b[1], b[2]),
        FORMAT_TMSF | FORMAT_SMPTE_24..=FORMAT_SMPTE_30DROP => format!("{:02}:{:02}:{:02}:{:02}", b[0], b[1], b[2], b[3]),
        _ => format!("{v}"),
    }
}

fn truth(v: u32) -> String {
    String::from(if v != 0 { "true" } else { "false" })
}

/// The text of the number a STATUS or GETDEVCAPS of `item` (with a
/// device's mark, as [`parse`] gives it) returned.
pub fn reply_text(msg: u32, item: u32, v: u32, tf: u32) -> String {
    use crate::table::{CD, SEQ, VIDEO};
    if msg == GETDEVCAPS {
        return match item {
            4 => String::from(type_name(v)),
            1..=3 | 5..=9 => truth(v),
            _ if item == VIDEO | 0x4003 => format!("{v}"),
            _ if item >> 16 == VIDEO >> 16 => truth(v),
            _ => format!("{v}"),
        };
    }
    match item {
        // A length in TMSF is one in MSF.
        1 if tf == FORMAT_TMSF => time(v, FORMAT_MSF),
        1 | 2 => time(v, tf),
        4 => String::from(mode_name(v)),
        5 | 7 => truth(v),
        6 => String::from(time_format_name(v)),
        _ if item == CD | 0x4001 => String::from(if v == 1088 { "audio" } else { "other" }),
        _ if item == SEQ | 0x400a => String::from(match v {
            1217 => "SMPTE 24",
            1218 => "SMPTE 25",
            1219 => "SMPTE 30 drop",
            1220 => "SMPTE 30",
            _ => "PPQN",
        }),
        _ if item == SEQ | 0x4003 || item == SEQ | 0x4007 || item == SEQ | 0x4008 => match v {
            0xffff => String::from("mapper"),
            0xfffd => String::from("none"),
            0x4002 => String::from("file"),
            _ => format!("{v}"),
        },
        _ if [0x4021, 0x4022, 0x4023, 0x4011, 0x402c].contains(&(item ^ VIDEO)) => truth(v),
        _ if [0x4014, 0x4018].contains(&(item ^ VIDEO)) => String::from(if v != 0 { "on" } else { "off" }),
        _ => format!("{v}"),
    }
}

/// An error's text (rs2's words; MCIERR_ codes only).
pub fn error_text(e: u32) -> Option<&'static str> {
    Some(match e {
        0 => "The specified command was carried out.",
        257 => "Invalid MCI device ID. Use the ID returned when opening the MCI device.",
        259 => "The driver cannot recognize the specified command parameter.",
        261 => "The driver cannot recognize the specified command.",
        262 => "There is a problem with your media device. Make sure it is working correctly.",
        263 => "The specified device is not open or is not recognized by MCI.",
        264 => "Not enough memory available for this task. Quit one or more applications and then try again.",
        265 => "The device name is already being used as an alias by this application. Use a unique alias.",
        266 => "There is an undetectable problem in loading the specified device driver.",
        267 => "No command was specified.",
        268 => "The output string was too large to fit in the return buffer. Increase the size of the buffer.",
        269 => "The specified command requires a character-string parameter. Please provide one.",
        270 => "The specified integer is invalid for this command.",
        271 => "The device driver returned an invalid return type.",
        272 => "There is a problem with the device driver.",
        273 => "The specified command requires a parameter. Please supply one.",
        274 => "The MCI device you are using does not support the specified command.",
        275 => "Cannot find the specified file. Make sure the path and filename are correct.",
        276 => "The device driver is not ready.",
        277 => "A problem occurred in initializing MCI.",
        278 => "There is a problem with the device driver. The driver has closed.",
        279 => "Cannot use 'all' as the device name with the specified command.",
        280 => "Errors occurred in more than one device. Specify each command and device separately.",
        281 => "Cannot determine the device type from the given filename extension.",
        282 => "The specified parameter is out of range for the specified command.",
        284 => "The specified parameters cannot be used together.",
        286 => "Cannot save the specified file. Make sure you have enough disk space.",
        287 => "Cannot find the specified device. Make sure it is installed and the name is correct.",
        288 => "The specified device is now being closed. Wait a few seconds, and then try again.",
        289 => "The specified alias is already being used in this application. Use a unique alias.",
        290 => "The specified parameter is invalid for this command.",
        291 => "The device driver is already in use. To share it, use the 'shareable' parameter with each 'open' command.",
        292 => "The specified command requires an alias, file, driver, or device name. Please supply one.",
        293 => "The specified value for the time format is invalid.",
        294 => "A closing double-quotation mark is missing from the parameter value.",
        295 => "A parameter or value was specified twice. Only specify it once.",
        296 => "The specified file cannot be played on the specified MCI device. The file may be corrupt, or not in the correct format.",
        297 => "A null parameter block was passed to MCI.",
        298 => "Cannot save an unnamed file. Supply a filename.",
        299 => "You must specify an alias when using the 'new' parameter.",
        300 => "Cannot use the 'notify' flag with auto-opened devices.",
        301 => "Cannot use a filename with the specified device.",
        302 => "Cannot carry out the commands in the order specified. Correct the command sequence, and then try again.",
        303 => "Cannot carry out the specified command on an auto-opened device. Wait until the device is closed, and then try again.",
        304 => "The filename is invalid. Make sure it is not longer than the system allows.",
        305 => "Cannot specify extra characters after a string enclosed in quotation marks.",
        306 => "The specified device is not installed on the system.",
        307 => "Cannot access the specified file or MCI device.",
        308 => "Cannot access the specified file or MCI device because the application cannot change directories.",
        309 => "Cannot access the specified file or MCI device because the application cannot change drives.",
        310 => "Specify a device or driver name that is less than 79 characters.",
        311 => "Specify a device or driver name that is less than 69 characters.",
        312 => "The specified command requires an integer parameter. Please provide one.",
        320 => "All wave devices that can play files in the current format are in use.",
        321 => "Cannot set the current wave device for play back because it is in use.",
        322 => "All wave devices that can record files in the current format are in use.",
        323 => "Cannot set the current wave device for recording because it is in use.",
        324 => "Any compatible waveform playback device may be used.",
        325 => "Any compatible waveform recording device may be used.",
        326 => "No wave device that can play files in the current format is installed.",
        327 => "The device you are trying to play to cannot recognize the current file format.",
        328 => "No wave device that can record files in the current format is installed.",
        329 => "The device you are trying to record from cannot recognize the current file format.",
        336 => "The time formats of the 'song pointer' and SMPTE are mutually exclusive.",
        337 => "The specified MIDI device is already in use.",
        338 => "The specified MIDI device is not installed on the system.",
        339 => "The current MIDI Mapper setup refers to a MIDI device that is not installed on the system.",
        340 => "An error occurred with the specified port.",
        341 => "All multimedia timers are being used by other applications.",
        342 => "The system does not have a current MIDI port specified.",
        343 => "This system has no installed MIDI devices.",
        346 => "There is no display window.",
        347 => "Could not create or use window.",
        348 => "Cannot read the specified file. Make sure the file is still present, or check your disk or network connection.",
        349 => "Cannot write to the specified file. Make sure you have enough disk space or are still connected to the network.",
        _ => return None,
    })
}
