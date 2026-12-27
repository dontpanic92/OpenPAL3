use ash::vk;
use std::rc::Rc;

use super::device::Device;

const QUERY_COUNT: u32 = 64;

pub(super) struct FrameTimestamps {
    device: Rc<Device>,
    pool: vk::QueryPool,
    period_ns: f64,
    mask: u64,
    intervals: Vec<&'static str>,
    recording: bool,
    submitted: bool,
}

impl FrameTimestamps {
    pub(super) fn new(
        device: Rc<Device>,
        valid_bits: u32,
        period_ns: f32,
    ) -> Result<Option<Self>, vk::Result> {
        if valid_bits == 0 {
            return Ok(None);
        }
        let info = vk::QueryPoolCreateInfo::default()
            .query_type(vk::QueryType::TIMESTAMP)
            .query_count(QUERY_COUNT);
        let pool = unsafe { device.vk_device().create_query_pool(&info, None)? };
        Ok(Some(Self {
            device,
            pool,
            period_ns: f64::from(period_ns),
            mask: u64::MAX >> (64 - valid_bits),
            intervals: Vec::new(),
            recording: false,
            submitted: false,
        }))
    }

    pub(super) fn begin(&mut self, command_buffer: vk::CommandBuffer, pre_passes: usize) {
        self.intervals.clear();
        self.recording = pre_passes <= QUERY_COUNT as usize - 2;
        if self.recording {
            unsafe {
                self.device.vk_device().cmd_reset_query_pool(
                    command_buffer,
                    self.pool,
                    0,
                    pre_passes as u32 + 2,
                );
            }
            self.write(command_buffer, 0);
        } else {
            crate::perf::count("vulkan.gpu.timestamp_capacity_skips", 1);
        }
    }

    pub(super) fn end_interval(&mut self, command_buffer: vk::CommandBuffer, name: &'static str) {
        if self.recording {
            self.intervals.push(name);
            self.write(command_buffer, self.intervals.len() as u32);
        }
    }

    fn write(&self, command_buffer: vk::CommandBuffer, index: u32) {
        // Use the same completion stage at both ends so adjacent intervals
        // partition the measured submission even when GPU stages overlap.
        unsafe {
            self.device.vk_device().cmd_write_timestamp(
                command_buffer,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                self.pool,
                index,
            );
        }
    }

    pub(super) fn mark_submitted(&mut self) {
        self.submitted = self.recording;
    }

    pub(super) fn resolve(&mut self) {
        if !std::mem::take(&mut self.submitted) {
            return;
        }
        let mut results = [0u64; QUERY_COUNT as usize];
        let samples = &mut results[..self.intervals.len() + 1];
        // The submission slot's fence already signaled; don't wait for queries.
        let result = unsafe {
            self.device.vk_device().get_query_pool_results(
                self.pool,
                0,
                samples,
                vk::QueryResultFlags::TYPE_64,
            )
        };
        if let Err(error) = result {
            log::warn!("Could not resolve frame GPU timestamps: {error}");
            return;
        }
        let mut total_ns = 0;
        for (name, pair) in self.intervals.iter().zip(samples.windows(2)) {
            let ns = elapsed_ns(pair[0], pair[1], self.mask, self.period_ns);
            crate::perf::count(name, ns);
            total_ns += ns;
        }

        crate::perf::count("vulkan.gpu.frame_ns", total_ns);
        crate::perf::count("vulkan.gpu.sampled_frames", 1);
    }
}

impl Drop for FrameTimestamps {
    fn drop(&mut self) {
        unsafe { self.device.vk_device().destroy_query_pool(self.pool, None) };
    }
}

fn elapsed_ns(start: u64, end: u64, mask: u64, period_ns: f64) -> u64 {
    let ticks = end.wrapping_sub(start) & mask;
    (ticks as f64 * period_ns).round() as u64
}

#[cfg(test)]
mod tests {
    use super::elapsed_ns;

    #[test]
    fn timestamp_delta_handles_queue_width_and_tick_period() {
        assert_eq!(elapsed_ns(0x1fc, 0x403, 0xff, 2.5), 18);
        assert_eq!(elapsed_ns(u64::MAX - 1, 2, u64::MAX, 2.5), 10);
    }
}
