//! Ejecuta el kernel `add_arrays` traducido por `metal2vulkan` y comprueba que `c[i] == a[i] + b[i]`.
//!
//! Reemplazo en Rust de `test/run_add_arrays.c`, usando carga dinámica de `libvulkan.so.1` mediante
//! `ash` (sin requerir cabeceras C de Vulkan para compilar).
//!
//! Uso:
//! ```text
//! cargo run --release --manifest-path test/run_add_arrays/Cargo.toml -- test/add_arrays.vulkan1.2.spv
//! ```
//!
//! Interfaz del SPIR-V (set 0): binding 0 = `a`, 1 = `b`, 2 = `c` (buffers de almacenamiento) y
//! 48 bytes de push constants (la región de dispatch de `metal2vulkan`; todo a cero = origen 0).
//! 64 hilos por grupo.
#![deny(unsafe_op_in_unsafe_fn)]

use std::env;
use std::ffi::CStr;
use std::fs;
use std::process::ExitCode;

use ash::vk;

const N: usize = 64;
const PUSH_BYTES: usize = 48;

fn decodificar_spirv(bytes: &[u8]) -> Result<Vec<u32>, String> {
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return Err(format!("SPIR-V inválido: tamaño {} no es múltiplo positivo de 4", bytes.len()));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

fn find_memory(
    mp: &vk::PhysicalDeviceMemoryProperties,
    bits: u32,
    want: vk::MemoryPropertyFlags,
) -> Option<u32> {
    for i in 0..mp.memory_type_count {
        if (bits & (1u32 << i)) != 0 && mp.memory_types[i as usize].property_flags.contains(want) {
            return Some(i);
        }
    }
    None
}

fn valores_iniciales() -> ([f32; N], [f32; N]) {
    let mut a = [0.0f32; N];
    let mut b = [0.0f32; N];
    for i in 0..N {
        a[i] = i as f32;
        b[i] = 1000.0 + 2.0 * (i as f32);
    }
    (a, b)
}

fn verificar_resultado(a: &[f32; N], b: &[f32; N], c: &[f32; N]) -> usize {
    let mut bad = 0usize;
    for i in 0..N {
        let esp = a[i] + b[i];
        if c[i] != esp {
            if bad < 4 {
                println!("  MAL c[{i}] = {}, esperado {esp}", c[i]);
            }
            bad += 1;
        }
    }
    bad
}

fn ejecutar(spv_words: &[u32]) -> Result<bool, String> {
    // SAFETY: carga `libvulkan.so.1` del sistema y resuelve los puntos de entrada Vulkan.
    let entry = unsafe { ash::Entry::load() }.map_err(|e| format!("cargar Vulkan: {e}"))?;
    let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_2);
    let ici = vk::InstanceCreateInfo::default().application_info(&app);
    // SAFETY: `ici` y `app` permanecen vivos durante `create_instance`.
    let inst = unsafe { entry.create_instance(&ici, None) }.map_err(|e| format!("vkCreateInstance: {e:?}"))?;

    // SAFETY: `inst` es una instancia Vulkan válida.
    let pds = unsafe { inst.enumerate_physical_devices() }.map_err(|e| format!("vkEnumeratePhysicalDevices: {e:?}"))?;
    let Some(&pd) = pds.first() else {
        return Err("sin dispositivos Vulkan".into());
    };

    // SAFETY: `pd` pertenece a `inst`.
    let (props, feats, mp, qf) = unsafe {
        (
            inst.get_physical_device_properties(pd),
            inst.get_physical_device_features(pd),
            inst.get_physical_device_memory_properties(pd),
            inst.get_physical_device_queue_family_properties(pd),
        )
    };
    // SAFETY: `props.device_name` es una cadena C terminada en NUL de la especificación Vulkan.
    let nombre = unsafe { CStr::from_ptr(props.device_name.as_ptr()) }.to_string_lossy();
    println!(
        "GPU: {nombre} (Vulkan {}.{})  shaderInt64={}",
        vk::api_version_major(props.api_version),
        vk::api_version_minor(props.api_version),
        feats.shader_int64
    );

    let family = qf
        .iter()
        .position(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))
        .ok_or_else(|| "sin cola de cómputo".to_string())? as u32;

    let prio = [1.0f32];
    let qci = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family)
        .queue_priorities(&prio)];
    // No se activa ninguna feature: el shader debe funcionar con las de serie.
    let dci = vk::DeviceCreateInfo::default().queue_create_infos(&qci);
    // SAFETY: `pd` y `dci` son válidos.
    let dev = unsafe { inst.create_device(pd, &dci, None) }.map_err(|e| format!("vkCreateDevice: {e:?}"))?;
    // SAFETY: `family` y cola 0 fueron creadas en `dci`.
    let queue = unsafe { dev.get_device_queue(family, 0) };

    let mut bufs = [vk::Buffer::null(); 3];
    let mut mems = [vk::DeviceMemory::null(); 3];
    let mut maps = [std::ptr::null_mut::<f32>(); 3];
    let buf_bytes = (N * std::mem::size_of::<f32>()) as vk::DeviceSize;
    for i in 0..3 {
        let bci = vk::BufferCreateInfo::default()
            .size(buf_bytes)
            .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: `dev` y `bci` son válidos.
        bufs[i] = unsafe { dev.create_buffer(&bci, None) }.map_err(|e| format!("vkCreateBuffer: {e:?}"))?;
        // SAFETY: `bufs[i]` pertenece a `dev`.
        let mr = unsafe { dev.get_buffer_memory_requirements(bufs[i]) };
        let mt = find_memory(
            &mp,
            mr.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )
        .ok_or_else(|| "sin memoria HOST_VISIBLE|HOST_COHERENT".to_string())?;
        let mai = vk::MemoryAllocateInfo::default()
            .allocation_size(mr.size)
            .memory_type_index(mt);
        // SAFETY: `mai` referencia un tipo de memoria válido de `pd`.
        mems[i] = unsafe { dev.allocate_memory(&mai, None) }.map_err(|e| format!("vkAllocateMemory: {e:?}"))?;
        // SAFETY: `mems[i]` cumple `mr` y no estaba enlazada previamente.
        unsafe { dev.bind_buffer_memory(bufs[i], mems[i], 0) }
            .map_err(|e| format!("vkBindBufferMemory: {e:?}"))?;
        // SAFETY: `mems[i]` es `HOST_VISIBLE` y tiene al menos `buf_bytes` alineados para `f32`.
        let p = unsafe { dev.map_memory(mems[i], 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }
            .map_err(|e| format!("vkMapMemory: {e:?}"))?;
        maps[i] = p.cast::<f32>();
    }

    let (init_a, init_b) = valores_iniciales();
    // SAFETY: cada `maps[i]` está mapeado con al menos `N * size_of::<f32>()` bytes coherentes con el host.
    unsafe {
        std::ptr::copy_nonoverlapping(init_a.as_ptr(), maps[0], N);
        std::ptr::copy_nonoverlapping(init_b.as_ptr(), maps[1], N);
        for i in 0..N {
            maps[2].add(i).write(-1.0f32);
        }
    }

    let binds: [vk::DescriptorSetLayoutBinding<'_>; 3] = std::array::from_fn(|i| {
        vk::DescriptorSetLayoutBinding::default()
            .binding(i as u32)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
    });
    let dslci = vk::DescriptorSetLayoutCreateInfo::default().bindings(&binds);
    // SAFETY: `dev` y `dslci` son válidos.
    let dsl = unsafe { dev.create_descriptor_set_layout(&dslci, None) }
        .map_err(|e| format!("vkCreateDescriptorSetLayout: {e:?}"))?;

    let pcr = [vk::PushConstantRange::default()
        .stage_flags(vk::ShaderStageFlags::COMPUTE)
        .offset(0)
        .size(PUSH_BYTES as u32)];
    let layouts = [dsl];
    let plci = vk::PipelineLayoutCreateInfo::default()
        .set_layouts(&layouts)
        .push_constant_ranges(&pcr);
    // SAFETY: `dev`, `dsl` y `pcr` son válidos.
    let pl = unsafe { dev.create_pipeline_layout(&plci, None) }
        .map_err(|e| format!("vkCreatePipelineLayout: {e:?}"))?;

    let smci = vk::ShaderModuleCreateInfo::default().code(spv_words);
    // SAFETY: `spv_words` es una slice válida de palabras SPIR-V de 32 bits.
    let sm = unsafe { dev.create_shader_module(&smci, None) }.map_err(|e| format!("vkCreateShaderModule: {e:?}"))?;

    let stage = vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::COMPUTE)
        .module(sm)
        .name(c"main");
    let cpci = [vk::ComputePipelineCreateInfo::default().layout(pl).stage(stage)];
    // SAFETY: `pl`, `sm` y `stage` son válidos.
    let pipes = unsafe { dev.create_compute_pipelines(vk::PipelineCache::null(), &cpci, None) }
        .map_err(|(_, e)| format!("vkCreateComputePipelines: {e:?}"))?;
    let pipe = pipes[0];
    println!("pipeline de cómputo creado");

    let ps = [vk::DescriptorPoolSize::default()
        .ty(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(3)];
    let dpci = vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&ps);
    // SAFETY: `dev` y `dpci` son válidos.
    let dp = unsafe { dev.create_descriptor_pool(&dpci, None) }
        .map_err(|e| format!("vkCreateDescriptorPool: {e:?}"))?;
    let dsai = vk::DescriptorSetAllocateInfo::default()
        .descriptor_pool(dp)
        .set_layouts(&layouts);
    // SAFETY: `dp` y `dsl` son válidos.
    let ds = unsafe { dev.allocate_descriptor_sets(&dsai) }
        .map_err(|e| format!("vkAllocateDescriptorSets: {e:?}"))?[0];

    let dbi: [[vk::DescriptorBufferInfo; 1]; 3] = std::array::from_fn(|i| {
        [vk::DescriptorBufferInfo::default()
            .buffer(bufs[i])
            .offset(0)
            .range(vk::WHOLE_SIZE)]
    });
    let wr: [vk::WriteDescriptorSet<'_>; 3] = std::array::from_fn(|i| {
        vk::WriteDescriptorSet::default()
            .dst_set(ds)
            .dst_binding(i as u32)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&dbi[i])
    });
    // SAFETY: `ds` y los 3 `bufs` pertenecen a `dev`.
    unsafe { dev.update_descriptor_sets(&wr, &[]) };

    let cpi = vk::CommandPoolCreateInfo::default().queue_family_index(family);
    // SAFETY: `dev` y `family` son válidos.
    let cp = unsafe { dev.create_command_pool(&cpi, None) }.map_err(|e| format!("vkCreateCommandPool: {e:?}"))?;
    let cbai = vk::CommandBufferAllocateInfo::default()
        .command_pool(cp)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    // SAFETY: `cp` pertenece a `dev`.
    let cb = unsafe { dev.allocate_command_buffers(&cbai) }
        .map_err(|e| format!("vkAllocateCommandBuffers: {e:?}"))?[0];

    let cbbi = vk::CommandBufferBeginInfo::default();
    let push = [0u8; PUSH_BYTES];
    // SAFETY: grabación secuencial del command buffer primario `cb` recién asignado.
    unsafe {
        dev.begin_command_buffer(cb, &cbbi)
            .map_err(|e| format!("vkBeginCommandBuffer: {e:?}"))?;
        dev.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, pipe);
        dev.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::COMPUTE, pl, 0, &[ds], &[]);
        dev.cmd_push_constants(cb, pl, vk::ShaderStageFlags::COMPUTE, 0, &push);
        dev.cmd_dispatch(cb, 1, 1, 1);
        dev.end_command_buffer(cb)
            .map_err(|e| format!("vkEndCommandBuffer: {e:?}"))?;
    }

    let fci = vk::FenceCreateInfo::default();
    // SAFETY: `dev` es válido.
    let fence = unsafe { dev.create_fence(&fci, None) }.map_err(|e| format!("vkCreateFence: {e:?}"))?;
    let cbs = [cb];
    let si = [vk::SubmitInfo::default().command_buffers(&cbs)];
    // SAFETY: `cb` está cerrado, `fence` no está señalizada y `queue` pertenece a `dev`.
    unsafe {
        dev.queue_submit(queue, &si, fence)
            .map_err(|e| format!("vkQueueSubmit: {e:?}"))?;
        dev.wait_for_fences(&[fence], true, 10_000_000_000)
            .map_err(|e| format!("vkWaitForFences: {e:?}"))?;
    }

    let mut out_c = [0.0f32; N];
    // SAFETY: tras `wait_for_fences` en memoria `HOST_COHERENT`, `maps[2]` contiene `N` `f32` válidos.
    unsafe { std::ptr::copy_nonoverlapping(maps[2], out_c.as_mut_ptr(), N) };

    let bad = verificar_resultado(&init_a, &init_b, &out_c);
    println!(
        "{}: {}/{} correctos  (c[0]={} c[1]={} c[63]={})",
        if bad != 0 { "RESULTADO INCORRECTO" } else { "OK" },
        N - bad,
        N,
        out_c[0],
        out_c[1],
        out_c[63]
    );
    Ok(bad == 0)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        eprintln!("uso: {} shader.spv", args.first().map_or("run-add-arrays", String::as_str));
        return ExitCode::from(2);
    }
    let bytes = match fs::read(&args[1]) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("abrir SPIR-V: {e}");
            return ExitCode::from(2);
        }
    };
    let spv = match decodificar_spirv(&bytes) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match ejecutar(&spv) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("FALLO {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spirv_y_verificacion() {
        assert!(decodificar_spirv(&[]).is_err());
        assert!(decodificar_spirv(&[1, 2, 3]).is_err());
        assert_eq!(decodificar_spirv(&0x0723_0203u32.to_le_bytes()).unwrap(), vec![0x0723_0203]);

        let (a, b) = valores_iniciales();
        let mut c = [0.0f32; N];
        for i in 0..N {
            c[i] = a[i] + b[i];
        }
        assert_eq!(verificar_resultado(&a, &b, &c), 0);
        c[7] = -99.0;
        assert_eq!(verificar_resultado(&a, &b, &c), 1);
    }
}
