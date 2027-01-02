//! Answering the agent.

use std::collections::HashMap;
use std::io::{self, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, Mutex};

use engine_fs::{FsProvider as _, LocalFsProvider};
use nebula_proto::host::{read_frame, write_frame, HostReply, HostRequest};
use nebula_proto::{BuilderRef, LaneKind};
use pulsar_nebula::{Builder, JobContext, Resources};

/// Where replies go: the standard output as it was, with whatever else writes
/// to standard output from now on sent to standard error.
pub fn claim_stdout() -> io::Result<Box<dyn Write + Send>> {
    #[cfg(unix)]
    {
        use std::os::fd::FromRawFd;
        // SAFETY: duplicating the process's own standard descriptors.
        let replies = unsafe {
            let replies = libc::dup(1);
            if replies < 0 || libc::dup2(2, 1) < 0 {
                return Err(io::Error::last_os_error());
            }
            std::fs::File::from_raw_fd(replies)
        };
        Ok(Box::new(replies))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        // A handle of the host's own to the pipe, which outlives the
        // descriptor that the next line closes.
        let replies = std::fs::File::from(io::stdout().as_handle().try_clone_to_owned()?);
        // SAFETY: duplicating the process's own standard descriptors. In a
        // console program this also moves the standard output handle, which
        // Rust's printing reads.
        if unsafe { libc::dup2(2, 1) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Box::new(replies))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(Box::new(io::stdout()))
    }
}

/// Every builder here, the engine's and the plugins', whatever a project would
/// say of them: a host has no project.
pub fn builders() -> impl Iterator<Item = &'static Builder> {
    pulsar_plugins::all_registered::<Builder>()
}

fn reply(to: &mut dyn Write, reply: &HostReply) -> io::Result<()> {
    let body = bincode::serde::encode_to_vec(reply, bincode::config::standard())
        .map_err(io::Error::other)?;
    write_frame(&mut { to }, &body)
}

/// Which of the `adapters` stand for this machine's graphics cards, as indices,
/// the best first. The list a driver stack gives is not a list of cards: a card
/// appears once for each graphics API, and a software renderer beside it.
fn cards(adapters: &[(wgpu::DeviceType, wgpu::Backend)]) -> Vec<usize> {
    use wgpu::DeviceType;
    let rank = |i: &usize| match adapters[*i].0 {
        DeviceType::DiscreteGpu => 0,
        DeviceType::IntegratedGpu => 1,
        DeviceType::VirtualGpu => 2,
        DeviceType::Other => 3,
        DeviceType::Cpu => 4,
    };
    let mut order: Vec<usize> = (0..adapters.len()).collect();
    order.sort_by_key(rank);
    // The best kind there is, through one API: two equal cards both stay.
    let Some(&best) = order.first() else {
        return order;
    };
    order.retain(|i| rank(i) == rank(&best) && adapters[*i].1 == adapters[best].1);
    order
}

/// The graphics devices made so far, by the agent's number of the card.
#[derive(Default)]
struct Devices(HashMap<u32, Resources>);

impl Devices {
    fn on(&mut self, gpu: u32) -> Result<Resources, String> {
        if let Some(resources) = self.0.get(&gpu) {
            return Ok(resources.clone());
        }
        let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
        let mut adapters: Vec<Option<wgpu::Adapter>> =
            pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
                .into_iter()
                .map(Some)
                .collect();
        let cards = cards(
            &adapters
                .iter()
                .flatten()
                .map(|a| {
                    let info = a.get_info();
                    (info.device_type, info.backend)
                })
                .collect::<Vec<_>>(),
        );
        // The agent's numbering is the order of its `--gpu` flags; a machine
        // with fewer cards than that shares them.
        let adapter = cards
            .get(gpu as usize % cards.len().max(1))
            .and_then(|&i| adapters[i].take())
            .ok_or("no graphics adapter")?;
        // The device the engine makes: Helio's features and limits, which the
        // bakes' material texture table needs (without partly bound binding
        // arrays it fills every one of the adapter's slots).
        let (device, queue) = engine_backend::services::render_runtimes::request_engine_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                label: Some("pulsar_builder_host"),
                ..Default::default()
            },
            &engine_state::settings::DevicePolicy::project(),
        )
        .map_err(|e| format!("no graphics device: {e}"))?;
        // What the bake builders ask for (`pulsar_nebula::baking::resources`).
        let resources = Resources::default()
            .with(Arc::new(device))
            .with(Arc::new(queue));
        self.0.insert(gpu, resources.clone());
        Ok(resources)
    }
}

/// One job. The error is the job's failure.
fn run(
    to: &Mutex<Box<dyn Write + Send>>,
    devices: &mut Devices,
    wanted: &BuilderRef,
    input: &Path,
    needed: &[std::path::PathBuf],
    gpu: Option<u32>,
) -> Result<Vec<u8>, String> {
    let builder = builders()
        .find(|b| b.id == wanted.id && b.version == wanted.version)
        .ok_or_else(|| format!("no plugin offers {}@{}", wanted.id, wanted.version))?;
    let read = |path: &Path| {
        LocalFsProvider::new()
            .read_file(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let input = read(input)?;
    let needed = needed
        .iter()
        .map(|path| read(path).map(Arc::new))
        .collect::<Result<Vec<_>, _>>()?;
    let resources = match builder.lane {
        LaneKind::Gpu => devices.on(gpu.unwrap_or(0))?,
        LaneKind::Cpu => Resources::default(),
    };
    let log = |line: String| {
        // A line that cannot be sent is not the job's failure.
        if let Ok(mut to) = to.lock() {
            let _ = reply(&mut **to, &HostReply::Log(line));
        }
    };
    let step = |_| {};
    let context = JobContext::new(&step, &log, &needed);
    catch_unwind(AssertUnwindSafe(|| {
        (builder.build)(&context, &resources, &input)
    }))
    .unwrap_or_else(|_| Err("the builder panicked".to_owned()))
}

pub fn serve(replies: Box<dyn Write + Send>) -> io::Result<()> {
    let replies = Mutex::new(replies);
    let mut devices = Devices::default();
    let mut requests = io::stdin().lock();
    while let Some(frame) = read_frame(&mut requests)? {
        let (request, _): (HostRequest, _) =
            bincode::serde::decode_from_slice(&frame, bincode::config::standard())
                .map_err(io::Error::other)?;
        let answer = match request {
            HostRequest::Describe => HostReply::Builders {
                host_version: crate::host_version(),
                builders: pulsar_nebula::describe(builders()).builders,
            },
            HostRequest::Run {
                builder,
                input,
                needed,
                output,
                gpu,
            } => match run(&replies, &mut devices, &builder, &input, &needed, gpu) {
                Ok(made) => {
                    LocalFsProvider::new()
                        .write_file(&output, &made)
                        .map_err(io::Error::other)?;
                    HostReply::Done
                }
                Err(why) => HostReply::Failed(why),
            },
        };
        let mut to = replies
            .lock()
            .map_err(|_| io::Error::other("the replies are broken"))?;
        reply(&mut **to, &answer)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::cards;
    use wgpu::Backend::{Dx12, Vulkan};
    use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu};

    #[test]
    fn a_card_counts_once_and_the_best_kind_wins() {
        let windows = [
            (IntegratedGpu, Vulkan),
            (DiscreteGpu, Vulkan),
            (DiscreteGpu, Vulkan),
            (DiscreteGpu, Dx12),
            (DiscreteGpu, Dx12),
            (Cpu, Dx12),
        ];
        assert_eq!(cards(&windows), [1, 2]);
        assert_eq!(cards(&[(Cpu, Vulkan)]), [0]);
        assert!(cards(&[]).is_empty());
    }
}
