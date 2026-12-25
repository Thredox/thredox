use crate::ffi;

pub fn schedule_once(delay_ms: u32, callback_id: i32) -> i32 {
    ffi::host_schedule_once(delay_ms, callback_id)
}

pub fn schedule_repeating(delay_ms: u32, period_ms: u32, callback_id: i32) -> i32 {
    ffi::host_schedule_repeating(delay_ms, period_ms, callback_id)
}

pub fn cancel_task(task_id: i32) -> bool {
    ffi::host_cancel_task(task_id)
}
