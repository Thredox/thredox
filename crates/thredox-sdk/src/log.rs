use crate::ffi;

pub fn trace(msg: &str) {
    ffi::host_log(0, msg);
}

pub fn debug(msg: &str) {
    ffi::host_log(1, msg);
}

pub fn info(msg: &str) {
    ffi::host_log(2, msg);
}

pub fn warn(msg: &str) {
    ffi::host_log(3, msg);
}

pub fn error(msg: &str) {
    ffi::host_log(4, msg);
}
