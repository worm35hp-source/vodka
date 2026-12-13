//! Run in isolation with the D3D12 debug layer and enhanced barriers available.

use super::*;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

#[test]
#[ignore = "requires enhanced barriers, async compute and the D3D12 debug layer"]
fn validate_barriers_on_direct_and_compute_queues() -> windows::core::Result<()> {
    assert!(crate::queues::async_compute());
    // SAFETY: enable validation before device creation. All COM objects and the
    // resource borrowed by each barrier live until the queue signals completion.
    unsafe {
        let mut debug = None::<ID3D12Debug>;
        D3D12GetDebugInterface(&mut debug)?;
        debug.unwrap().EnableDebugLayer();
        let mut device = None::<ID3D12Device10>;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)?;
        let device = device.unwrap();
        let messages: ID3D12InfoQueue = device.cast()?;
        messages.ClearStoredMessages();
        for kind in [
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            D3D12_COMMAND_LIST_TYPE_COMPUTE,
        ] {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: kind,
                    ..Default::default()
                })?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList7 =
                device.CreateCommandList(0, kind, &alloc, None)?;

            let mut resource = None::<ID3D12Resource>;
            device.CreateCommittedResource3(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC1 {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: 16,
                    Height: 16,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                },
                D3D12_BARRIER_LAYOUT_COMMON,
                None,
                None,
                None,
                &mut resource,
            )?;
            let resource = resource.unwrap();
            let mut prev = (LAYOUT_COMMON, ACCESS_COMMON);
            for (layout, access) in [
                (
                    D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COMMON,
                    ACCESS_UNORDERED_ACCESS,
                ),
                (
                    D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_GENERIC_READ,
                    ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE,
                ),
                (
                    D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_UNORDERED_ACCESS,
                    ACCESS_UNORDERED_ACCESS,
                ),
                (
                    D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_SHADER_RESOURCE,
                    ACCESS_SHADER_RESOURCE,
                ),
                (
                    D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COPY_SOURCE,
                    ACCESS_COPY_SOURCE,
                ),
                (
                    D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COPY_DEST,
                    ACCESS_COPY_DEST,
                ),
                (D3D12_BARRIER_LAYOUT_COMMON, ACCESS_COMMON),
            ] {
                let next = (layout.0 as u32, access);
                let barrier = Texture {
                    sync: [SYNC_ALL; 2],
                    access: [prev.1, next.1],
                    layout: [prev.0, next.0],
                    resource: resource.as_raw(),
                    sub: WHOLE,
                    flags: 0,
                };
                record(&list, &[], &[barrier]);
                prev = next;
            }

            let mut globals = vec![
                Global {
                    sync: [SYNC_ALL_SHADING; 2],
                    access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
                },
                Global {
                    sync: [SYNC_ALL_SHADING | SYNC_COMPUTE_SHADING; 2],
                    access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
                },
                Global {
                    sync: [SYNC_COMPUTE_SHADING; 2],
                    access: [ACCESS_COMMON; 2],
                },
            ];
            dedup_globals_with(&mut globals, true);
            assert_eq!(globals.len(), 2);
            record(&list, &globals, &[]);
            let closed = list.Close();
            if closed.is_ok() {
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
                queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                queue.Signal(&fence, 1)?;
                // A null event makes this test wait synchronously.
                fence.SetEventOnCompletion(1, Default::default())?;
                device.GetDeviceRemovedReason()?;
            }
            for i in 0..messages.GetNumStoredMessages() {
                let mut size = 0;
                messages.GetMessage(i, None, &mut size)?;
                let mut storage = vec![0u64; size.div_ceil(8)];
                let msg = storage.as_mut_ptr().cast::<D3D12_MESSAGE>();
                messages.GetMessage(i, Some(msg), &mut size)?;
                if (*msg).Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 {
                    let text = std::slice::from_raw_parts(
                        (*msg).pDescription,
                        (*msg).DescriptionByteLength,
                    );
                    panic!("{kind:?}: {}", String::from_utf8_lossy(text));
                }
            }
            closed?;
            messages.ClearStoredMessages();
        }
    }
    Ok(())
}
