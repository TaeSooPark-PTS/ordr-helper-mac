use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Single elementary operation extracted dynamically from Warcraft III's pointer-obfuscation prologue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecryptOp {
    Add(u64),
    Xor(u64),
    Rol(u32),
    Ror(u32),
    Neg,
    Bswap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptProgram {
    pub ops: Vec<DecryptOp>,
}

impl DecryptProgram {
    #[inline]
    pub fn eval(&self, mut v: u64) -> u64 {
        for &op in &self.ops {
            match op {
                DecryptOp::Add(k) => v = v.wrapping_add(k),
                DecryptOp::Xor(k) => v ^= k,
                DecryptOp::Rol(n) => v = v.rotate_left(n),
                DecryptOp::Ror(n) => v = v.rotate_right(n),
                DecryptOp::Neg => v = v.wrapping_neg(),
                DecryptOp::Bswap => v = v.swap_bytes(),
            }
        }
        v
    }
}

/// Complete set of runtime RVAs, obfuscation decryption programs, and struct field offsets
/// dynamically derived from the installed macOS Warcraft III x86_64 Mach-O binary.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ResolvedOffsets {
    pub binary_path: String,
    pub binary_size: u64,

    // Verification fingerprints (RVA relative to runtime __TEXT base)
    pub rva_fp_get_unit_type_id: u64,
    pub rva_fp_cunit_rtti: u64,

    // Global pointers & vtables (RVA relative to runtime __TEXT base)
    pub rva_cunit_vtable: u64,
    pub rva_object_table_ptr: u64,
    pub rva_game_war3_ptr: u64,
    pub game_war3_decrypt: DecryptProgram,
    pub rva_unit_pool_ptr: u64,
    pub unit_pool_decrypt: DecryptProgram,

    // CGameWar3 & CPlayerWar3 offsets
    pub game_local_player_offset: u64,
    pub game_player_count_offset: u64,
    pub game_player_array_offset: u64,
    pub game_start_loc_table_offset: u64,
    pub player_start_loc_idx_offset: u64,
    pub player_slot_state_offset: u64,
    pub player_game_result_ref_offset: u64,
    pub player_states_base_offset: Option<u64>,
    pub player_state_stride: u64,
    pub player_resource_divisor: i32,
    pub sync_int_id1_offset: u64,
    pub sync_int_value_offset: u64,
    pub player_techtree_offset: u64,

    // CPlayerTechtree ability-availability hash table offsets
    pub techtree_abil_buckets_offset: u64,
    pub techtree_abil_mask_offset: u64,
    pub techtree_node_key_offset: usize,
    pub techtree_node_flag_offset: usize,

    // CDataAllocator<CUnit> & CUnit offsets
    pub expected_unit_size: u32,
    pub unit_type_id_offset: usize,
    pub unit_owner_offset: usize,
    pub unit_hidden_offset: usize,
    pub unit_hidden_mask: u8,
    pub unit_dead_offset: usize,
    pub unit_dead_mask: u8,
    pub unit_illusion_offset: usize,
    pub unit_illusion_mask: u8,
    pub unit_pos_ref_offset: usize,
    pub unit_ability_head_offset: usize,
    pub unit_inventory_ptr_offset: usize,
    pub unit_vertex_color_offset: usize,

    // CAbilityInventory offsets
    pub inv_slot_count_offset: u64,
    pub inv_slots_array_offset: u64,

    // Diagnostics summary
    pub scan_ms: u64,
}

impl ResolvedOffsets {
    pub fn summary(&self) -> String {
        let res_tag = if self.player_states_base_offset.is_some() {
            "res=ok"
        } else {
            "res=off"
        };
        format!(
            "CGame=+{:#x} ({} ops), CUnitPool=+{:#x} ({} ops, sz={:#x}), vtbl=+{:#x}, objTbl=+{:#x}, {}, scan={}ms",
            self.rva_game_war3_ptr,
            self.game_war3_decrypt.ops.len(),
            self.rva_unit_pool_ptr,
            self.unit_pool_decrypt.ops.len(),
            self.expected_unit_size,
            self.rva_cunit_vtable,
            self.rva_object_table_ptr,
            res_tag,
            self.scan_ms,
        )
    }
}

// MARK: - Minimal Mach-O 64-bit Parser

#[derive(Debug, Clone)]
struct Segment {
    name: String,
    vmaddr: u64,
    fileoff: u64,
    filesize: u64,
}

struct MachO {
    data: Vec<u8>,
    text_vmaddr: u64,
    text_sect_va: u64,
    text_sect_size: u64,
    text_seg: Segment,
    data_seg: Segment,
    segments: Vec<Segment>,
}

impl MachO {
    fn parse(data: Vec<u8>) -> Result<Self, String> {
        if data.len() < 32 {
            return Err("binary too small".into());
        }
        let magic = read_u32(&data, 0);
        if magic != 0xfeedfacf {
            return Err(format!("not a 64-bit Mach-O (magic={:#x})", magic));
        }
        let cputype = read_u32(&data, 4);
        if cputype != 0x01000007 {
            return Err(format!("expected x86_64 Mach-O (cputype={:#x})", cputype));
        }
        let ncmds = read_u32(&data, 16) as usize;
        let mut off = 32usize;
        let mut segments = Vec::new();
        let mut text_sect_va = 0u64;
        let mut text_sect_size = 0u64;

        for _ in 0..ncmds {
            if off + 8 > data.len() {
                break;
            }
            let cmd = read_u32(&data, off);
            let cmdsize = read_u32(&data, off + 4) as usize;
            if cmdsize < 8 || off + cmdsize > data.len() {
                break;
            }
            // LC_SEGMENT_64 = 0x19
            if cmd == 0x19 && cmdsize >= 72 {
                let segname = read_fixed_cstr(&data[off + 8..off + 24]);
                let vmaddr = read_u64(&data, off + 24);
                let fileoff = read_u64(&data, off + 40);
                let filesize = read_u64(&data, off + 48);
                let nsects = read_u32(&data, off + 64) as usize;
                segments.push(Segment {
                    name: segname.clone(),
                    vmaddr,
                    fileoff,
                    filesize,
                });
                if segname == "__TEXT" {
                    let mut soff = off + 72;
                    for _ in 0..nsects {
                        if soff + 80 > off + cmdsize {
                            break;
                        }
                        let sectname = read_fixed_cstr(&data[soff..soff + 16]);
                        if sectname == "__text" {
                            text_sect_va = read_u64(&data, soff + 32);
                            text_sect_size = read_u64(&data, soff + 40);
                        }
                        soff += 80;
                    }
                }
            }
            off += cmdsize;
        }

        let text_seg = segments
            .iter()
            .find(|s| s.name == "__TEXT")
            .cloned()
            .ok_or("__TEXT segment not found")?;
        let data_seg = segments
            .iter()
            .find(|s| s.name == "__DATA")
            .cloned()
            .ok_or("__DATA segment not found")?;
        if text_sect_va == 0 || text_sect_size == 0 {
            return Err("__TEXT,__text section not found".into());
        }
        Ok(Self {
            data,
            text_vmaddr: text_seg.vmaddr,
            text_sect_va,
            text_sect_size,
            text_seg,
            data_seg,
            segments,
        })
    }

    fn va_to_off(&self, va: u64) -> Option<usize> {
        for s in &self.segments {
            if va >= s.vmaddr && va < s.vmaddr.saturating_add(s.filesize) {
                let off = s.fileoff + (va - s.vmaddr);
                if (off as usize) < self.data.len() {
                    return Some(off as usize);
                }
            }
        }
        None
    }

    fn slice_va(&self, va: u64, len: usize) -> Option<&[u8]> {
        let off = self.va_to_off(va)?;
        self.data.get(off..off + len)
    }

    fn read_u64_va(&self, va: u64) -> Option<u64> {
        let s = self.slice_va(va, 8)?;
        Some(read_u64(s, 0))
    }

    fn read_i32_va(&self, va: u64) -> Option<i32> {
        let s = self.slice_va(va, 4)?;
        Some(read_i32(s, 0))
    }

    fn read_cstr_va(&self, va: u64) -> Option<String> {
        let off = self.va_to_off(va)?;
        let tail = &self.data[off..];
        let end = tail.iter().position(|&b| b == 0)?;
        if end > 256 {
            return None;
        }
        Some(String::from_utf8_lossy(&tail[..end]).into_owned())
    }

    fn find_bytes_in_seg(&self, seg: &Segment, needle: &[u8]) -> Option<u64> {
        let start = seg.fileoff as usize;
        let end = (seg.fileoff + seg.filesize).min(self.data.len() as u64) as usize;
        let hay = &self.data[start..end];
        let pos = find_subslice(hay, needle)?;
        Some(seg.vmaddr + pos as u64)
    }

    fn find_qword_in_data(&self, val: u64) -> Vec<u64> {
        let needle = val.to_le_bytes();
        let start = self.data_seg.fileoff as usize;
        let end = (self.data_seg.fileoff + self.data_seg.filesize).min(self.data.len() as u64) as usize;
        let mut out = Vec::new();
        let mut cur = start;
        while cur + 8 <= end {
            if self.data[cur..cur + 8] == needle {
                out.push(self.data_seg.vmaddr + (cur - start) as u64);
            }
            cur += 8;
        }
        out
    }

    fn resolve_rtti_vtable(&self, mangled_name: &[u8]) -> Result<(u64, u64), String> {
        let str_va = self
            .find_bytes_in_seg(&self.text_seg, mangled_name)
            .ok_or_else(|| format!("RTTI string not found: {:?}", String::from_utf8_lossy(mangled_name)))?;
        for r in self.find_qword_in_data(str_va) {
            let ti_va = r - 8;
            let vt_slots = self.find_qword_in_data(ti_va);
            if let Some(&slot) = vt_slots.first() {
                return Ok((str_va, slot + 8));
            }
        }
        Err(format!("RTTI vtable not found for {:?}", String::from_utf8_lossy(mangled_name)))
    }

    /// Find all `e8 <rel32>` calls to `target_va` inside `[start_va, end_va)`.
    fn find_calls(&self, start_va: u64, end_va: u64, target_va: u64) -> Vec<u64> {
        let Some(start_off) = self.va_to_off(start_va) else { return Vec::new() };
        let Some(end_off) = self.va_to_off(end_va.saturating_sub(1)).map(|x| x + 1) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut i = start_off;
        while i + 5 <= end_off {
            if self.data[i] == 0xe8 {
                let rel = read_i32(&self.data, i + 1) as i64;
                let call_va = start_va + (i - start_off) as u64;
                let dest = (call_va as i64 + 5 + rel) as u64;
                if dest == target_va {
                    out.push(call_va);
                }
            }
            i += 1;
        }
        out
    }
}

// MARK: - Symbolic x86_64 Pointer-Obfuscation Extractor

#[derive(Debug, Clone)]
enum RegVal {
    Unknown,
    Const(u64),
    Addr(u64),
    Expr { ptr_va: u64, ops: Vec<DecryptOp> },
}

/// Symbolically step through the opening x86_64 instructions of a function (up to `max_bytes`)
/// to extract the encrypted global pointer VA and its exact decryption operation sequence.
fn extract_pointer_decrypt(macho: &MachO, fn_va: u64, max_bytes: usize) -> Result<(u64, DecryptProgram), String> {
    let code = macho
        .slice_va(fn_va, max_bytes)
        .ok_or_else(|| format!("cannot read function bytes at {:#x}", fn_va))?;

    let mut regs: [RegVal; 16] = std::array::from_fn(|_| RegVal::Unknown);
    let mut ip = 0usize;
    let mut best: Option<(u64, Vec<DecryptOp>)> = None;

    while ip < code.len() {
        let cur_va = fn_va + ip as u64;
        let b0 = code[ip];

        // Skip common prologue pushes (50..57, 41 50..57) and sub rsp, imm8 (48 83 ec XX)
        if (0x50..=0x57).contains(&b0) {
            ip += 1;
            continue;
        }
        if b0 == 0x41 && ip + 1 < code.len() && (0x50..=0x57).contains(&code[ip + 1]) {
            ip += 2;
            continue;
        }
        if b0 == 0x48 && ip + 2 < code.len() && code[ip + 1] == 0x89 && code[ip + 2] == 0xe5 {
            ip += 3; // mov rbp, rsp
            continue;
        }
        if b0 == 0x48 && ip + 3 < code.len() && code[ip + 1] == 0x83 && code[ip + 2] == 0xec {
            ip += 4; // sub rsp, imm8
            continue;
        }
        if b0 == 0x48 && ip + 6 < code.len() && code[ip + 1] == 0x81 && code[ip + 2] == 0xec {
            ip += 7; // sub rsp, imm32
            continue;
        }

        // Stop on branch / call / ret once we have an extracted decrypt expression
        if matches!(b0, 0x74 | 0x75 | 0xe8 | 0xe9 | 0xc3) {
            if best.is_some() {
                break;
            }
            // If we hit a branch before finding anything, fail cleanly
            break;
        }
        if b0 == 0x0f && ip + 1 < code.len() && matches!(code[ip + 1], 0x84 | 0x85) {
            break;
        }

        // Handle REX-prefixed 64-bit instructions (0x48..=0x4f)
        if (0x48..=0x4f).contains(&b0) && ip + 1 < code.len() {
            let rex_r = ((b0 >> 2) & 1) as usize;
            let rex_b = (b0 & 1) as usize;
            let op = code[ip + 1];

            // movabs reg, imm64 : REX.W (0x48|0x49) B8+rd <u64>
            if (0xb8..=0xbf).contains(&op) && ip + 10 <= code.len() {
                let reg = (rex_b << 3) | ((op - 0xb8) as usize);
                let imm = read_u64(code, ip + 2);
                regs[reg] = RegVal::Const(imm);
                ip += 10;
                continue;
            }

            if ip + 2 < code.len() {
                let modrm = code[ip + 2];
                let m = (modrm >> 6) & 3;
                let reg_field = (rex_r << 3) | (((modrm >> 3) & 7) as usize);
                let rm_field = (rex_b << 3) | ((modrm & 7) as usize);

                // lea reg, [rip + disp32]
                if op == 0x8d && m == 0 && (modrm & 7) == 5 && ip + 7 <= code.len() {
                    let disp = read_i32(code, ip + 3) as i64;
                    let target = (cur_va as i64 + 7 + disp) as u64;
                    regs[reg_field] = RegVal::Addr(target);
                    ip += 7;
                    continue;
                }

                // mov reg, [rip + disp32]  --> loads encrypted global pointer directly!
                if op == 0x8b && m == 0 && (modrm & 7) == 5 && ip + 7 <= code.len() {
                    let disp = read_i32(code, ip + 3) as i64;
                    let target = (cur_va as i64 + 7 + disp) as u64;
                    regs[reg_field] = RegVal::Expr {
                        ptr_va: target,
                        ops: Vec::new(),
                    };
                    ip += 7;
                    continue;
                }

                // mov reg, [rm] (mod=00, rm_low != 4, 5)
                if op == 0x8b && m == 0 && (modrm & 7) != 4 && (modrm & 7) != 5 {
                    if let RegVal::Addr(ptr_va) = regs[rm_field] {
                        regs[reg_field] = RegVal::Expr {
                            ptr_va,
                            ops: Vec::new(),
                        };
                    } else {
                        regs[reg_field] = RegVal::Unknown;
                    }
                    ip += 3;
                    continue;
                }

                // mov reg, [rbp/r13 + 0] (x86_64 encodes [rbp]/[r13] as mod=01, rm=101, disp8=0)
                if op == 0x8b && m == 1 && (modrm & 7) == 5 && ip + 4 <= code.len() && code[ip + 3] == 0 {
                    if let RegVal::Addr(ptr_va) = regs[rm_field] {
                        regs[reg_field] = RegVal::Expr {
                            ptr_va,
                            ops: Vec::new(),
                        };
                    } else {
                        regs[reg_field] = RegVal::Unknown;
                    }
                    ip += 4;
                    continue;
                }

                // Register-to-register ALU ops (mod == 3)
                if m == 3 {
                    match op {
                        // mov rm, reg (0x89) / mov reg, rm (0x8b)
                        0x89 => {
                            regs[rm_field] = regs[reg_field].clone();
                            ip += 3;
                            continue;
                        }
                        0x8b => {
                            regs[reg_field] = regs[rm_field].clone();
                            ip += 3;
                            continue;
                        }
                        // add rm, reg (0x01) / add reg, rm (0x03)
                        0x01 | 0x03 => {
                            let (dst, src) = if op == 0x01 { (rm_field, reg_field) } else { (reg_field, rm_field) };
                            let next = combine_commutative(&regs[dst], &regs[src], DecryptOp::Add);
                            if let RegVal::Expr { ptr_va, ref ops } = next {
                                if !ops.is_empty() {
                                    best = Some((ptr_va, ops.clone()));
                                }
                            }
                            regs[dst] = next;
                            ip += 3;
                            continue;
                        }
                        // xor rm, reg (0x31) / xor reg, rm (0x33)
                        0x31 | 0x33 => {
                            let (dst, src) = if op == 0x31 { (rm_field, reg_field) } else { (reg_field, rm_field) };
                            let next = combine_commutative(&regs[dst], &regs[src], DecryptOp::Xor);
                            if let RegVal::Expr { ptr_va, ref ops } = next {
                                if !ops.is_empty() {
                                    best = Some((ptr_va, ops.clone()));
                                }
                            }
                            regs[dst] = next;
                            ip += 3;
                            continue;
                        }
                        // sub rm, reg (0x29) / sub reg, rm (0x2b)
                        0x29 | 0x2b => {
                            let (dst, src) = if op == 0x29 { (rm_field, reg_field) } else { (reg_field, rm_field) };
                            if let (RegVal::Expr { ptr_va, ops }, RegVal::Const(k)) = (&regs[dst], &regs[src]) {
                                let mut new_ops = ops.clone();
                                new_ops.push(DecryptOp::Add(k.wrapping_neg()));
                                best = Some((*ptr_va, new_ops.clone()));
                                regs[dst] = RegVal::Expr { ptr_va: *ptr_va, ops: new_ops };
                            }
                            ip += 3;
                            continue;
                        }
                        // rol/ror rm, imm8 (0xc1 /0 = rol, /1 = ror)
                        0xc1 if ip + 3 < code.len() => {
                            let subop = (modrm >> 3) & 7;
                            let imm = code[ip + 3] as u32;
                            if let RegVal::Expr { ptr_va, ref mut ops } = regs[rm_field] {
                                match subop {
                                    0 => ops.push(DecryptOp::Rol(imm)),
                                    1 => ops.push(DecryptOp::Ror(imm)),
                                    _ => {}
                                }
                                best = Some((ptr_va, ops.clone()));
                            }
                            ip += 4;
                            continue;
                        }
                        // rol/ror rm, 1 (0xd1 /0 = rol, /1 = ror)
                        0xd1 => {
                            let subop = (modrm >> 3) & 7;
                            if let RegVal::Expr { ptr_va, ref mut ops } = regs[rm_field] {
                                match subop {
                                    0 => ops.push(DecryptOp::Rol(1)),
                                    1 => ops.push(DecryptOp::Ror(1)),
                                    _ => {}
                                }
                                best = Some((ptr_va, ops.clone()));
                            }
                            ip += 3;
                            continue;
                        }
                        // not (0xf7 /2) / neg (0xf7 /3)
                        0xf7 => {
                            let subop = (modrm >> 3) & 7;
                            if let RegVal::Expr { ptr_va, ref mut ops } = regs[rm_field] {
                                match subop {
                                    2 => ops.push(DecryptOp::Xor(u64::MAX)),
                                    3 => ops.push(DecryptOp::Neg),
                                    _ => {}
                                }
                                best = Some((ptr_va, ops.clone()));
                            }
                            ip += 3;
                            continue;
                        }
                        _ => {}
                    }
                }

                // bswap r64 : REX.W 0F C8+rd
                if op == 0x0f && (0xc8..=0xcf).contains(&modrm) {
                    let reg = (rex_b << 3) | ((modrm - 0xc8) as usize);
                    if let RegVal::Expr { ptr_va, ref mut ops } = regs[reg] {
                        ops.push(DecryptOp::Bswap);
                        best = Some((ptr_va, ops.clone()));
                    }
                    ip += 3;
                    continue;
                }
            }
        }

        // Skip benign 2-byte `xor reg32, reg32` (31/33 mod=11) or `mov reg32, imm32` (b8..bf)
        if matches!(b0, 0x31 | 0x33) && ip + 1 < code.len() && (code[ip + 1] >> 6) == 3 {
            ip += 2;
            continue;
        }
        if (0xb8..=0xbf).contains(&b0) && ip + 5 <= code.len() {
            ip += 5;
            continue;
        }

        // Unknown instruction: if we already extracted a decrypt chain, stop cleanly
        if best.is_some() {
            break;
        }
        ip += 1;
    }

    match best {
        Some((ptr_va, ops)) if !ops.is_empty() => Ok((ptr_va, DecryptProgram { ops })),
        _ => Err(format!("could not extract pointer decrypt sequence at {:#x}", fn_va)),
    }
}

fn combine_commutative(a: &RegVal, b: &RegVal, ctor: fn(u64) -> DecryptOp) -> RegVal {
    match (a, b) {
        (RegVal::Expr { ptr_va, ops }, RegVal::Const(k))
        | (RegVal::Const(k), RegVal::Expr { ptr_va, ops }) => {
            let mut next = ops.clone();
            next.push(ctor(*k));
            RegVal::Expr {
                ptr_va: *ptr_va,
                ops: next,
            }
        }
        _ => RegVal::Unknown,
    }
}

// MARK: - Main Dynamic Binary Scanner

pub fn scan_warcraft_binary<P: AsRef<Path>>(path: P) -> Result<ResolvedOffsets, String> {
    let t0 = std::time::Instant::now();
    let path_str = path.as_ref().to_string_lossy().into_owned();
    let data = fs::read(path.as_ref()).map_err(|e| format!("failed to read {}: {}", path_str, e))?;
    let binary_size = data.len() as u64;
    let macho = MachO::parse(data)?;

    // 1. Resolve CUnit RTTI vtable & InstanceGenerator<CUnit>::Alloc
    let (cunit_str_va, cunit_vtable_va) = macho.resolve_rtti_vtable(b"5CUnit\0")?;
    let (_, ig_vtable_va) = macho.resolve_rtti_vtable(b"17InstanceGeneratorI5CUnitE\0")?;
    let ig_alloc_fn = macho
        .read_u64_va(ig_vtable_va)
        .ok_or("failed to read InstanceGenerator<CUnit>::Alloc vtable[0]")?;

    let (unit_pool_ptr_va, unit_pool_decrypt) = extract_pointer_decrypt(&macho, ig_alloc_fn, 0x60)?;
    let expected_unit_size = extract_mov_esi_imm32(&macho, ig_alloc_fn, 0x80)
        .ok_or("failed to extract CUnit sizeof from InstanceGenerator<CUnit>::Alloc")?;

    // 2. Discover JASS registerNative function & full ordered JASS native map
    let fp_get_unit_type_id_va = macho
        .find_bytes_in_seg(&macho.text_seg, b"GetUnitTypeId\0")
        .ok_or("GetUnitTypeId string not found")?;

    let natives = resolve_jass_natives(&macho, fp_get_unit_type_id_va)?;

    let fn_get_local_player = *natives.get("GetLocalPlayer").ok_or("GetLocalPlayer not resolved")?;
    let fn_get_unit_type_id = *natives.get("GetUnitTypeId").ok_or("GetUnitTypeId not resolved")?;
    let fn_get_owning_player = *natives.get("GetOwningPlayer").ok_or("GetOwningPlayer not resolved")?;
    let fn_is_unit_hidden = *natives.get("IsUnitHidden").ok_or("IsUnitHidden not resolved")?;
    let fn_is_unit_illusion = *natives.get("IsUnitIllusion").ok_or("IsUnitIllusion not resolved")?;
    let fn_is_unit_type = *natives.get("IsUnitType").ok_or("IsUnitType not resolved")?;
    let fn_set_vertex_color = *natives.get("SetUnitVertexColor").ok_or("SetUnitVertexColor not resolved")?;
    let fn_get_unit_x = *natives.get("GetUnitX").ok_or("GetUnitX not resolved")?;
    let fn_get_ability_level = *natives.get("GetUnitAbilityLevel").ok_or("GetUnitAbilityLevel not resolved")?;
    let fn_unit_item_in_slot = *natives.get("UnitItemInSlot").ok_or("UnitItemInSlot not resolved")?;
    let fn_get_start_loc_x = *natives.get("GetStartLocationX").ok_or("GetStartLocationX not resolved")?;
    let fn_get_player_start_loc = *natives.get("GetPlayerStartLocation").ok_or("GetPlayerStartLocation not resolved")?;
    let fn_get_player_slot_state = *natives
        .get("GetPlayerSlotState")
        .ok_or("GetPlayerSlotState not resolved")?;
    let fn_remove_player = *natives
        .get("RemovePlayer")
        .ok_or("RemovePlayer not resolved")?;
    let fn_set_player_abil_avail = *natives
        .get("SetPlayerAbilityAvailable")
        .ok_or("SetPlayerAbilityAvailable not resolved")?;

    // 3. Extract CGameWar3* global pointer, dynamic decryption program, and localPlayerId offset
    let (game_war3_ptr_va, game_war3_decrypt) = extract_pointer_decrypt(&macho, fn_get_local_player, 0x70)?;
    let game_local_player_offset = extract_local_player_offset(&macho, fn_get_local_player, 0x80)
        .ok_or("failed to extract game_local_player_offset from GetLocalPlayer")?;

    // 4. Extract CUnit::typeId offset from GetUnitTypeId (`mov eax, [rax + disp8]`)
    let unit_type_id_offset = extract_mov_eax_rax_disp(&macho, fn_get_unit_type_id, 0x30)
        .ok_or("failed to extract unit_type_id_offset from GetUnitTypeId")? as usize;

    // 5. Extract CUnit::owner + CGameWar3 player count & array offsets from GetOwningPlayer
    let (unit_owner_offset, game_player_count_offset, game_player_array_offset) =
        extract_owner_and_player_array(&macho, fn_get_owning_player, cunit_vtable_va)?;

    // 6. Extract hidden / illusion / dead flag offsets & masks
    let (unit_hidden_offset, unit_hidden_mask) = extract_flag_byte(&macho, fn_is_unit_hidden, 0x30)
        .ok_or("failed to extract unit_hidden_offset from IsUnitHidden")?;
    let (unit_illusion_offset, unit_illusion_mask) = extract_flag_byte(&macho, fn_is_unit_illusion, 0x30)
        .ok_or("failed to extract unit_illusion_offset from IsUnitIllusion")?;
    let (unit_dead_offset, unit_dead_mask) = extract_dead_flag(&macho, fn_is_unit_type, cunit_vtable_va)?;

    // 7. Extract vertexColor offset from SetUnitVertexColor
    let unit_vertex_color_offset = extract_vertex_color_offset(&macho, fn_set_vertex_color, 0xc0, expected_unit_size)
        .ok_or("failed to extract unit_vertex_color_offset from SetUnitVertexColor")?;

    // 8. Extract CUnit position ref offset from GetUnitX -> CUnit::GetPos
    let unit_pos_ref_offset = extract_unit_pos_offset(&macho, fn_get_unit_x, cunit_vtable_va)?;

    // 9. Extract global CObjectTable* RVA + CUnit ability head offset from GetUnitAbilityLevel
    let (object_table_ptr_va, unit_ability_head_offset) =
        extract_object_table_and_ability_head(&macho, fn_get_ability_level)?;

    // 10. Extract CUnit inventory ptr + CAbilityInventory slot offsets from UnitItemInSlot
    let (unit_inventory_ptr_offset, inv_slot_count_offset, inv_slots_array_offset) =
        extract_inventory_offsets(&macho, fn_unit_item_in_slot)?;

    // 11. Extract StartLocation table offset & CPlayerWar3 startLocIdx offset
    let game_start_loc_table_offset = extract_start_loc_table_offset(&macho, fn_get_start_loc_x, 0x80)
        .ok_or("failed to extract game_start_loc_table_offset from GetStartLocationX")?;
    let player_start_loc_idx_offset = extract_mov_eax_rax_disp(&macho, fn_get_player_start_loc, 0x30)
        .ok_or("failed to extract player_start_loc_idx_offset from GetPlayerStartLocation")?;
    let player_slot_state_offset = extract_mov_eax_rax_disp(&macho, fn_get_player_slot_state, 0x30)
        .ok_or("failed to extract player_slot_state_offset from GetPlayerSlotState")?;
    let (player_game_result_ref_offset, sync_int_id1_offset, sync_int_value_offset, get_sync_int_va) =
        extract_player_game_result_offsets(&macho, fn_remove_player)?;
    let (player_states_base_offset, player_state_stride, player_resource_divisor) = natives
        .get("GetPlayerState")
        .copied()
        .and_then(|fn_va| {
            extract_player_state_offsets(
                &macho,
                fn_va,
                get_sync_int_va,
                player_game_result_ref_offset,
                sync_int_id1_offset,
            )
        })
        .map(|(base_off, stride, div)| (Some(base_off), stride, div))
        .unwrap_or((None, 0, 1));

    // 12. Extract CPlayerWar3 -> CPlayerTechtree ability-availability hash table offsets
    let (
        player_techtree_offset,
        techtree_abil_buckets_offset,
        techtree_abil_mask_offset,
        techtree_node_key_offset,
        techtree_node_flag_offset,
    ) = extract_player_techtree_offsets(&macho, fn_set_player_abil_avail)?;

    let base = macho.text_vmaddr;
    Ok(ResolvedOffsets {
        binary_path: path_str,
        binary_size,
        rva_fp_get_unit_type_id: fp_get_unit_type_id_va - base,
        rva_fp_cunit_rtti: cunit_str_va - base,
        rva_cunit_vtable: cunit_vtable_va - base,
        rva_object_table_ptr: object_table_ptr_va - base,
        rva_game_war3_ptr: game_war3_ptr_va - base,
        game_war3_decrypt,
        rva_unit_pool_ptr: unit_pool_ptr_va - base,
        unit_pool_decrypt,
        game_local_player_offset,
        game_player_count_offset,
        game_player_array_offset,
        game_start_loc_table_offset,
        player_start_loc_idx_offset,
        player_slot_state_offset,
        player_game_result_ref_offset,
        player_states_base_offset,
        player_state_stride,
        player_resource_divisor,
        sync_int_id1_offset,
        sync_int_value_offset,
        player_techtree_offset,
        techtree_abil_buckets_offset,
        techtree_abil_mask_offset,
        techtree_node_key_offset,
        techtree_node_flag_offset,
        expected_unit_size,
        unit_type_id_offset,
        unit_owner_offset,
        unit_hidden_offset,
        unit_hidden_mask,
        unit_dead_offset,
        unit_dead_mask,
        unit_illusion_offset,
        unit_illusion_mask,
        unit_pos_ref_offset,
        unit_ability_head_offset,
        unit_inventory_ptr_offset,
        unit_vertex_color_offset,
        inv_slot_count_offset,
        inv_slots_array_offset,
        scan_ms: t0.elapsed().as_millis() as u64,
    })
}

// MARK: - JASS Native Table Dynamic Resolver

fn resolve_jass_natives(macho: &MachO, get_unit_type_id_str_va: u64) -> Result<HashMap<String, u64>, String> {
    let text_start = macho.text_sect_va;
    let text_end = macho.text_sect_va + macho.text_sect_size;
    let start_off = macho.va_to_off(text_start).ok_or("invalid __text start")?;
    let end_off = macho.va_to_off(text_end - 1).ok_or("invalid __text end")? + 1;

    // Step 1: Find `lea rdx, [rip + disp32]` pointing to "GetUnitTypeId"
    let mut lea_va = None;
    let mut i = start_off;
    while i + 7 <= end_off {
        if macho.data[i] == 0x48 && macho.data[i + 1] == 0x8d && macho.data[i + 2] == 0x15 {
            let disp = read_i32(&macho.data, i + 3) as i64;
            let cur_va = text_start + (i - start_off) as u64;
            if (cur_va as i64 + 7 + disp) as u64 == get_unit_type_id_str_va {
                lea_va = Some(cur_va);
                break;
            }
        }
        i += 1;
    }
    let lea_va = lea_va.ok_or("LEA reference to GetUnitTypeId not found")?;

    // Step 2: Find the immediately following `call registerNative` and preceding `call getScriptVM`
    let after = macho.slice_va(lea_va, 0x30).ok_or("slice after GetUnitTypeId failed")?;
    let mut register_native_va = None;
    for j in 7..after.len().saturating_sub(5) {
        if after[j] == 0xe8 {
            let rel = read_i32(after, j + 1) as i64;
            register_native_va = Some((lea_va as i64 + j as i64 + 5 + rel) as u64);
            break;
        }
    }
    let register_native_va = register_native_va.ok_or("registerNative call not found after GetUnitTypeId")?;

    let before = macho
        .slice_va(lea_va.saturating_sub(0x10), 0x10)
        .ok_or("slice before GetUnitTypeId failed")?;
    let mut get_vm_va = None;
    for j in (0..before.len().saturating_sub(4)).rev() {
        if before[j] == 0xe8 {
            let rel = read_i32(before, j + 1) as i64;
            get_vm_va = Some((lea_va as i64 - 0x10 + j as i64 + 5 + rel) as u64);
            break;
        }
    }
    let get_vm_va = get_vm_va.ok_or("getScriptVM call not found before GetUnitTypeId")?;

    // Step 3: Find ALL calls to registerNative across __text and group into clusters
    let all_calls = macho.find_calls(text_start, text_end, register_native_va);
    let mut clusters: Vec<Vec<u64>> = Vec::new();
    for c in all_calls {
        if let Some(last) = clusters.last_mut() {
            if c - *last.last().unwrap() <= 0x20000 {
                last.push(c);
                continue;
            }
        }
        clusters.push(vec![c]);
    }
    if clusters.len() < 2 {
        return Err(format!("expected >=2 native registrar clusters, found {}", clusters.len()));
    }

    // Identify stub cluster (contains lea_va) and real native cluster (largest other cluster > 1000 calls)
    let stub_cluster = clusters
        .iter()
        .find(|cl| cl.first().unwrap() <= &lea_va && &lea_va <= cl.last().unwrap())
        .ok_or("stub registrar cluster not found")?;
    let real_cluster = clusters
        .iter()
        .filter(|cl| !std::ptr::eq(*cl, stub_cluster))
        .max_by_key(|cl| cl.len())
        .filter(|cl| cl.len() > 1000)
        .ok_or("real native registrar cluster not found")?;

    // Step 4: Extract ordered native names from stub cluster
    let mut stub_names = Vec::with_capacity(stub_cluster.len());
    for &cva in stub_cluster {
        let win_start = cva.saturating_sub(0x40);
        let win = macho.slice_va(win_start, (cva - win_start) as usize).unwrap_or(&[]);
        let mut found = String::new();
        if win.len() >= 7 {
            for j in (0..=win.len() - 7).rev() {
                if win[j] == 0x48 && win[j + 1] == 0x8d && win[j + 2] == 0x15 {
                    let disp = read_i32(win, j + 3) as i64;
                    let str_va = (win_start as i64 + j as i64 + 7 + disp) as u64;
                    if let Some(s) = macho.read_cstr_va(str_va) {
                        found = s;
                        break;
                    }
                }
            }
        }
        stub_names.push(found);
    }

    // Step 5: Extract ordered native fn pointers from real cluster
    let mut real_fns = Vec::with_capacity(real_cluster.len());
    for (idx, &cva) in real_cluster.iter().enumerate() {
        let prev = if idx > 0 { real_cluster[idx - 1] } else { cva.saturating_sub(0x300) };
        let win_start = prev.max(cva.saturating_sub(0x500));
        let win = macho.slice_va(win_start, (cva - win_start) as usize).unwrap_or(&[]);
        let mut fn_va = 0u64;
        if win.len() >= 12 {
            // Find `call get_vm_va` right before the stack-string decrypter
            for j in (0..=win.len() - 5).rev() {
                if win[j] == 0xe8 {
                    let rel = read_i32(win, j + 1) as i64;
                    let dest = (win_start as i64 + j as i64 + 5 + rel) as u64;
                    if dest == get_vm_va {
                        // Look back up to 0x40 bytes for LEA pointing into __text
                        let back_start = j.saturating_sub(0x40);
                        for k in (back_start..=j.saturating_sub(7)).rev() {
                            if (win[k] == 0x48 || win[k] == 0x4c)
                                && win[k + 1] == 0x8d
                                && (win[k + 2] & 0xc7) == 0x05
                            {
                                let disp = read_i32(win, k + 3) as i64;
                                let cand = (win_start as i64 + k as i64 + 7 + disp) as u64;
                                if cand >= text_start && cand < text_end {
                                    fn_va = cand;
                                    break;
                                }
                            }
                        }
                        break;
                    }
                }
            }
        }
        real_fns.push(fn_va);
    }

    let mut map = HashMap::new();
    for (idx, name) in stub_names.into_iter().enumerate() {
        if idx < real_fns.len() && !name.is_empty() && real_fns[idx] != 0 {
            map.insert(name, real_fns[idx]);
        }
    }
    Ok(map)
}

// MARK: - Targeted Field Offset Extractors

fn extract_mov_esi_imm32(macho: &MachO, fn_va: u64, len: usize) -> Option<u32> {
    let code = macho.slice_va(fn_va, len)?;
    // Look for `e8 <call>` followed shortly by `be <imm32>` (`mov esi, imm32`) where imm32 in 0x200..0x4000
    let mut saw_call = false;
    let mut i = 0;
    while i + 5 <= code.len() {
        if code[i] == 0xe8 {
            saw_call = true;
            i += 5;
            continue;
        }
        if saw_call && code[i] == 0xbe {
            let v = read_u32(code, i + 1);
            if (0x200..=0x4000).contains(&v) {
                return Some(v);
            }
        }
        i += 1;
    }
    None
}

fn extract_local_player_offset(macho: &MachO, fn_va: u64, len: usize) -> Option<u64> {
    let code = macho.slice_va(fn_va, len)?;
    // Find `0f b7 [mod=10] <disp32>` (`movzx reg32, word ptr [reg + disp32]`).
    // GetLocalPlayer has two: first is observer/replay (+0x2656), second is normal local player (+0x2654).
    let mut hits = Vec::new();
    let mut i = 0;
    while i + 7 <= code.len() {
        if code[i] == 0x0f && code[i + 1] == 0xb7 && (code[i + 2] >> 6) == 2 && (code[i + 2] & 7) != 4 {
            let disp = read_u32(code, i + 3) as u64;
            if (0x1000..=0x8000).contains(&disp) {
                hits.push(disp);
            }
            i += 7;
            continue;
        }
        i += 1;
    }
    hits.last().copied()
}

fn extract_mov_eax_rax_disp(macho: &MachO, fn_va: u64, len: usize) -> Option<u64> {
    let code = macho.slice_va(fn_va, len)?;
    let mut i = 0;
    while i + 3 <= code.len() {
        // `8b 40 <disp8>` = mov eax, [rax + disp8]
        if code[i] == 0x8b && code[i + 1] == 0x40 {
            let d = code[i + 2] as u64;
            if d > 0 {
                return Some(d);
            }
        }
        // `8b 80 <disp32>` = mov eax, [rax + disp32]
        if i + 6 <= code.len() && code[i] == 0x8b && code[i + 1] == 0x80 {
            let d = read_u32(code, i + 2) as u64;
            if d > 0 && d < 0x4000 {
                return Some(d);
            }
        }
        i += 1;
    }
    None
}

fn extract_flag_byte(macho: &MachO, fn_va: u64, len: usize) -> Option<(usize, u8)> {
    let code = macho.slice_va(fn_va, len)?;
    let mut off_found = None;
    let mut mask_found = None;
    let mut i = 0;
    while i + 3 <= code.len() {
        // `8a 40 <disp8>` or `8a 47 <disp8>` = mov al, byte ptr [rax/rdi + disp8]
        if code[i] == 0x8a && (code[i + 1] == 0x40 || code[i + 1] == 0x47) && off_found.is_none() {
            off_found = Some(code[i + 2] as usize);
            i += 3;
            continue;
        }
        // `8a 80 <disp32>` or `8a 87 <disp32>` = mov al, byte ptr [rax/rdi + disp32]
        if i + 6 <= code.len()
            && code[i] == 0x8a
            && (code[i + 1] == 0x80 || code[i + 1] == 0x87)
            && off_found.is_none()
        {
            off_found = Some(read_u32(code, i + 2) as usize);
            i += 6;
            continue;
        }
        // `24 <imm8>` = and al, imm8
        if code[i] == 0x24 && off_found.is_some() {
            mask_found = Some(code[i + 1]);
            break;
        }
        i += 1;
    }
    Some((off_found?, mask_found?))
}

fn extract_owner_and_player_array(
    macho: &MachO,
    fn_get_owning_player: u64,
    cunit_vtable_va: u64,
) -> Result<(usize, u64, u64), String> {
    // 2nd `call` inside GetOwningPlayer is CUnit::GetOwnerPlayer
    let code = macho
        .slice_va(fn_get_owning_player, 0x40)
        .ok_or("cannot read GetOwningPlayer")?;
    let mut calls = Vec::new();
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xe8 {
            let rel = read_i32(code, i + 1) as i64;
            calls.push((fn_get_owning_player as i64 + i as i64 + 5 + rel) as u64);
        }
    }
    let helper_va = *calls.get(1).ok_or("CUnit::GetOwnerPlayer helper call not found")?;
    let hcode = macho
        .slice_va(helper_va, 0x70)
        .ok_or("cannot read CUnit::GetOwnerPlayer")?;

    // Find `ff 90 <disp32>` (`call qword ptr [rax + vtbl_off]`)
    let mut vtbl_off = None;
    let mut get_player_va = None;
    for i in 0..hcode.len().saturating_sub(6) {
        if hcode[i] == 0xff && hcode[i + 1] == 0x90 && vtbl_off.is_none() {
            vtbl_off = Some(read_u32(hcode, i + 2) as u64);
        }
        if hcode[i] == 0xe9 && vtbl_off.is_some() {
            let rel = read_i32(hcode, i + 1) as i64;
            get_player_va = Some((helper_va as i64 + i as i64 + 5 + rel) as u64);
            break;
        }
    }
    let vtbl_off = vtbl_off.ok_or("vtable call in CUnit::GetOwnerPlayer not found")?;
    let owner_fn = macho
        .read_u64_va(cunit_vtable_va + vtbl_off)
        .ok_or("CUnit::GetOwnerId vtable entry unreadable")?;
    let owner_code = macho.slice_va(owner_fn, 0x20).ok_or("CUnit::GetOwnerId unreadable")?;

    // Find `8b 87 <disp32>` (`mov eax, [rdi + disp32]`)
    let mut owner_off = None;
    for i in 0..owner_code.len().saturating_sub(6) {
        if owner_code[i] == 0x8b && owner_code[i + 1] == 0x87 {
            owner_off = Some(read_u32(owner_code, i + 2) as usize);
            break;
        }
    }
    let owner_off = owner_off.ok_or("unit_owner_offset not found in CUnit::GetOwnerId")?;

    // Extract playerCount (+0x26c0) & playerArray (+0x26c8) from CGameWar3::GetPlayer
    let get_player_va = get_player_va.ok_or("CGameWar3::GetPlayer jmp not found")?;
    let gp_code = macho.slice_va(get_player_va, 0x38).ok_or("CGameWar3::GetPlayer unreadable")?;
    let mut pcount_off = None;
    let mut parray_off = None;
    for i in 0..gp_code.len().saturating_sub(8) {
        // `39 b7 <disp32>` = cmp dword ptr [rdi + disp32], esi
        if gp_code[i] == 0x39 && gp_code[i + 1] == 0xb7 && pcount_off.is_none() {
            pcount_off = Some(read_u32(gp_code, i + 2) as u64);
        }
        // `48 8b 84 c7 <disp32>` = mov rax, qword ptr [rdi + 8*rax + disp32]
        if gp_code[i] == 0x48
            && gp_code[i + 1] == 0x8b
            && gp_code[i + 2] == 0x84
            && gp_code[i + 3] == 0xc7
        {
            parray_off = Some(read_u32(gp_code, i + 4) as u64);
            break;
        }
    }
    Ok((
        owner_off,
        pcount_off.ok_or("game_player_count_offset not found")?,
        parray_off.ok_or("game_player_array_offset not found")?,
    ))
}

fn extract_dead_flag(macho: &MachO, fn_is_unit_type: u64, cunit_vtable_va: u64) -> Result<(usize, u8), String> {
    let code = macho.slice_va(fn_is_unit_type, 0x50).ok_or("IsUnitType unreadable")?;
    // Find jump table `48 8d 15 <disp32>` (lea rdx, [rip + disp32])
    let mut jtbl_va = None;
    for i in 0..code.len().saturating_sub(7) {
        if code[i] == 0x48 && code[i + 1] == 0x8d && code[i + 2] == 0x15 {
            let disp = read_i32(code, i + 3) as i64;
            jtbl_va = Some((fn_is_unit_type as i64 + i as i64 + 7 + disp) as u64);
            break;
        }
    }
    let jtbl_va = jtbl_va.ok_or("IsUnitType jump table not found")?;
    // Case 1 = UNIT_TYPE_DEAD
    let rel = macho
        .read_i32_va(jtbl_va + 4)
        .ok_or("IsUnitType case 1 unreadable")? as i64;
    let case1_va = (jtbl_va as i64 + rel) as u64;
    let c1 = macho.slice_va(case1_va, 0x20).ok_or("IsUnitType case 1 code unreadable")?;

    // Find `ff a0 <disp32>` (`jmp qword ptr [rax + vtbl_off]`)
    let mut vtbl_off = None;
    for i in 0..c1.len().saturating_sub(6) {
        if c1[i] == 0xff && c1[i + 1] == 0xa0 {
            vtbl_off = Some(read_u32(c1, i + 2) as u64);
            break;
        }
    }
    let vtbl_off = vtbl_off.ok_or("IsDead vtable jmp not found")?;
    let dead_fn = macho
        .read_u64_va(cunit_vtable_va + vtbl_off)
        .ok_or("CUnit::IsDead vtable entry unreadable")?;
    extract_flag_byte(macho, dead_fn, 0x20).ok_or_else(|| "unit_dead_offset not found in CUnit::IsDead".into())
}

fn extract_vertex_color_offset(macho: &MachO, fn_va: u64, len: usize, unit_size: u32) -> Option<usize> {
    let code = macho.slice_va(fn_va, len)?;
    // Look for `mov dword ptr [r12 + disp32], reg` (41 89 [mod=10 rm=100] 24 <disp32>) or `89 [mod=10] <disp32>`
    // with disp32 inside [0x400, unit_size - 4]
    let mut i = 0;
    while i + 8 <= code.len() {
        if (code[i] == 0x41 || code[i] == 0x45)
            && code[i + 1] == 0x89
            && (code[i + 2] >> 6) == 2
            && (code[i + 2] & 7) == 4
            && code[i + 3] == 0x24
        {
            let d = read_u32(code, i + 4);
            if d >= 0x400 && d + 4 <= unit_size {
                return Some(d as usize);
            }
        }
        if code[i] == 0x89 && (code[i + 1] >> 6) == 2 && (code[i + 1] & 7) != 4 {
            let d = read_u32(code, i + 2);
            if d >= 0x400 && d + 4 <= unit_size {
                return Some(d as usize);
            }
        }
        i += 1;
    }
    None
}

fn extract_unit_pos_offset(macho: &MachO, fn_get_unit_x: u64, cunit_vtable_va: u64) -> Result<usize, String> {
    let code = macho.slice_va(fn_get_unit_x, 0x30).ok_or("GetUnitX unreadable")?;
    // Find `ff 91 <disp32>` (`call qword ptr [rcx + vtbl_off]`)
    let mut vtbl_off = None;
    for i in 0..code.len().saturating_sub(6) {
        if code[i] == 0xff && (code[i + 1] == 0x91 || code[i + 1] == 0x90) {
            vtbl_off = Some(read_u32(code, i + 2) as u64);
            break;
        }
    }
    let vtbl_off = vtbl_off.ok_or("GetPos vtable call not found in GetUnitX")?;
    let pos_fn = macho
        .read_u64_va(cunit_vtable_va + vtbl_off)
        .ok_or("CUnit::GetPos vtable entry unreadable")?;
    let pcode = macho.slice_va(pos_fn, 0x20).ok_or("CUnit::GetPos unreadable")?;
    // Find `48 8d 87 <disp32>` (`lea rax, [rdi + disp32]`)
    for i in 0..pcode.len().saturating_sub(7) {
        if pcode[i] == 0x48 && pcode[i + 1] == 0x8d && pcode[i + 2] == 0x87 {
            return Ok(read_u32(pcode, i + 3) as usize);
        }
    }
    Err("unit_pos_ref_offset not found in CUnit::GetPos".into())
}

fn extract_object_table_and_ability_head(macho: &MachO, fn_va: u64) -> Result<(u64, usize), String> {
    let code = macho.slice_va(fn_va, 0x110).ok_or("GetUnitAbilityLevel unreadable")?;
    // 1. Find `lea rcx, [rip + disp32]` pointing inside __DATA -> CObjectTable*
    let mut obj_table_va = None;
    let mut find_abil_va = None;
    for i in 0..code.len().saturating_sub(7) {
        if (code[i] == 0x48 || code[i] == 0x4c)
            && code[i + 1] == 0x8d
            && (code[i + 2] & 0xc7) == 0x05
            && obj_table_va.is_none()
        {
            let disp = read_i32(code, i + 3) as i64;
            let cand = (fn_va as i64 + i as i64 + 7 + disp) as u64;
            if cand >= macho.data_seg.vmaddr && cand < macho.data_seg.vmaddr + 0x600000 {
                obj_table_va = Some(cand);
            }
        }
        // After obj_table_va is found, the next `e8` call is CUnit::FindAbility
        if obj_table_va.is_some() && code[i] == 0xe8 && i > 0x50 {
            let rel = read_i32(code, i + 1) as i64;
            find_abil_va = Some((fn_va as i64 + i as i64 + 5 + rel) as u64);
            break;
        }
    }
    let obj_table_va = obj_table_va.ok_or("CObjectTable* LEA not found in GetUnitAbilityLevel")?;
    let find_abil_va = find_abil_va.ok_or("CUnit::FindAbility call not found in GetUnitAbilityLevel")?;

    // 2. Inside CUnit::FindAbility, find the AgentRef pair check:
    //    `8b 87 <off+4>` (`mov eax, [rdi + off+4]`) followed immediately by `23 87 <off>` (`and eax, [rdi + off]`)
    let fcode = macho.slice_va(find_abil_va, 0x180).ok_or("CUnit::FindAbility unreadable")?;
    let mut abil_head_off = None;
    for i in 0..fcode.len().saturating_sub(12) {
        if fcode[i] == 0x8b && fcode[i + 1] == 0x87 && fcode[i + 6] == 0x23 && fcode[i + 7] == 0x87 {
            let d2 = read_u32(fcode, i + 2);
            let d1 = read_u32(fcode, i + 8);
            if d2 == d1 + 4 {
                abil_head_off = Some(d1 as usize);
                break;
            }
        }
    }
    let abil_head_off = abil_head_off.ok_or("unit_ability_head_offset not found in CUnit::FindAbility")?;
    Ok((obj_table_va, abil_head_off))
}

fn extract_inventory_offsets(macho: &MachO, fn_unit_item_in_slot: u64) -> Result<(usize, u64, u64), String> {
    let code = macho.slice_va(fn_unit_item_in_slot, 0x50).ok_or("UnitItemInSlot unreadable")?;
    let mut calls = Vec::new();
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xe8 {
            let rel = read_i32(code, i + 1) as i64;
            calls.push((fn_unit_item_in_slot as i64 + i as i64 + 5 + rel) as u64);
        }
    }
    // 3rd call is CUnit::GetItemInSlot (0x100f48a90)
    let get_item_va = *calls.get(2).ok_or("CUnit::GetItemInSlot call not found")?;
    let gcode = macho.slice_va(get_item_va, 0x50).ok_or("CUnit::GetItemInSlot unreadable")?;

    // First `48 8b bf <disp32>` (`mov rdi, qword ptr [rdi + disp32]`) is slot-0 inventory pointer (+0x758)
    let mut inv_ptr_off = None;
    let mut inv_method_va = None;
    for i in 0..gcode.len().saturating_sub(7) {
        if gcode[i] == 0x48 && gcode[i + 1] == 0x8b && gcode[i + 2] == 0xbf && inv_ptr_off.is_none() {
            inv_ptr_off = Some(read_u32(gcode, i + 3) as usize);
        }
        if gcode[i] == 0xe9 && inv_ptr_off.is_some() {
            let rel = read_i32(gcode, i + 1) as i64;
            inv_method_va = Some((get_item_va as i64 + i as i64 + 5 + rel) as u64);
            break;
        }
    }
    let inv_ptr_off = inv_ptr_off.ok_or("unit_inventory_ptr_offset not found")?;
    let inv_method_va = inv_method_va.ok_or("CAbilityInventory::GetItemInSlot jmp not found")?;

    let icode = macho.slice_va(inv_method_va, 0x80).ok_or("CAbilityInventory::GetItemInSlot unreadable")?;
    let mut slot_cnt_off = None;
    let mut slots_arr_off = None;
    for i in 0..icode.len().saturating_sub(7) {
        // `39 b7 <disp32>` = cmp dword ptr [rdi + disp32], esi
        if icode[i] == 0x39 && icode[i + 1] == 0xb7 && slot_cnt_off.is_none() {
            slot_cnt_off = Some(read_u32(icode, i + 2) as u64);
        }
        // `48 8b 83 <disp32>` = mov rax, qword ptr [rbx + disp32]
        if icode[i] == 0x48 && icode[i + 1] == 0x8b && icode[i + 2] == 0x83 && slot_cnt_off.is_some() {
            let d = read_u32(icode, i + 3) as u64;
            if d == slot_cnt_off.unwrap() + 8 {
                slots_arr_off = Some(d);
                break;
            }
        }
    }
    Ok((
        inv_ptr_off,
        slot_cnt_off.ok_or("inv_slot_count_offset not found")?,
        slots_arr_off.ok_or("inv_slots_array_offset not found")?,
    ))
}

fn extract_start_loc_table_offset(macho: &MachO, fn_va: u64, len: usize) -> Option<u64> {
    let code = macho.slice_va(fn_va, len)?;
    // Look for `8b 9c c8 <disp32>` (`mov ebx, dword ptr [rax + 8*rcx + disp32]`)
    for i in 0..code.len().saturating_sub(7) {
        if code[i] == 0x8b && (code[i + 1] >> 6) == 2 && (code[i + 1] & 7) == 4 && (code[i + 2] >> 6) == 3 {
            let d = read_u32(code, i + 3) as u64;
            if (0x1000..=0x8000).contains(&d) {
                return Some(d);
            }
        }
    }
    None
}

fn extract_player_techtree_offsets(
    macho: &MachO,
    fn_set_player_abil_avail: u64,
) -> Result<(u64, u64, u64, usize, usize), String> {
    let code = macho
        .slice_va(fn_set_player_abil_avail, 0x38)
        .ok_or("SetPlayerAbilityAvailable unreadable")?;
    let mut calls = Vec::new();
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xe8 {
            let rel = read_i32(code, i + 1) as i64;
            calls.push((fn_set_player_abil_avail as i64 + i as i64 + 5 + rel) as u64);
        }
    }
    // 2nd call is CPlayerWar3::SetAbilityAvailable
    let pset_va = *calls.get(1).ok_or("CPlayerWar3::SetAbilityAvailable call not found")?;
    let pcode = macho
        .slice_va(pset_va, 0x30)
        .ok_or("CPlayerWar3::SetAbilityAvailable unreadable")?;

    // Extract `48 8b bf <disp32>` (`mov rdi, qword ptr [rdi + 0x638]`) and immediate `call CPlayerTechtree::SetAbilityAvailable`
    let mut techtree_off = None;
    let mut tset_va = None;
    for i in 0..pcode.len().saturating_sub(7) {
        if pcode[i] == 0x48 && pcode[i + 1] == 0x8b && pcode[i + 2] == 0xbf && techtree_off.is_none() {
            techtree_off = Some(read_u32(pcode, i + 3) as u64);
        }
        if pcode[i] == 0xe8 && techtree_off.is_some() {
            let rel = read_i32(pcode, i + 1) as i64;
            tset_va = Some((pset_va as i64 + i as i64 + 5 + rel) as u64);
            break;
        }
    }
    let techtree_off = techtree_off.ok_or("player_techtree_offset not found")?;
    let tset_va = tset_va.ok_or("CPlayerTechtree::SetAbilityAvailable call not found")?;

    let tcode = macho
        .slice_va(tset_va, 0xc0)
        .ok_or("CPlayerTechtree::SetAbilityAvailable unreadable")?;

    // Extract:
    //   `41 8b 87 <disp32>` (mov eax, dword ptr [r15 + mask_off])
    //   `49 8b 97 <disp32>` (mov rdx, qword ptr [r15 + buckets_off])
    //   `39 48 <disp8>`     (cmp dword ptr [rax + key_off], ecx)
    //   `8b 48 <disp8>`     (mov ecx, dword ptr [rax + flag_off])
    let mut mask_off = None;
    let mut buckets_off = None;
    let mut key_off = None;
    let mut flag_off = None;

    for i in 0..tcode.len().saturating_sub(7) {
        // Mask: 32-bit load from [r15 + disp32] (41 8b 87 <d32> or 8b 8b <d32>)
        if mask_off.is_none()
            && ((tcode[i] == 0x41 && tcode[i + 1] == 0x8b && (tcode[i + 2] & 0xc7) == 0x87)
                || (tcode[i] == 0x8b && (tcode[i + 1] & 0xc7) == 0x83))
        {
            let d = if tcode[i] == 0x41 {
                read_u32(tcode, i + 3) as u64
            } else {
                read_u32(tcode, i + 2) as u64
            };
            if (0x20..=0x400).contains(&d) {
                mask_off = Some(d);
            }
        }
        // Buckets pointer: 64-bit load from [r15 + disp32] (49 8b [mod=10 rm=7] <d32>)
        if buckets_off.is_none()
            && mask_off.is_some()
            && tcode[i] == 0x49
            && tcode[i + 1] == 0x8b
            && (tcode[i + 2] & 0xc7) == 0x87
        {
            let d = read_u32(tcode, i + 3) as u64;
            if (0x10..=0x400).contains(&d) && d + 0x10 == mask_off.unwrap() {
                buckets_off = Some(d);
            }
        }
        // Key compare: `39 48 <disp8>` (`cmp [rax + disp8], ecx`)
        if key_off.is_none() && buckets_off.is_some() && tcode[i] == 0x39 && tcode[i + 1] == 0x48 {
            key_off = Some(tcode[i + 2] as usize);
        }
        // Flag load: `8b 48 <disp8>` (`mov ecx, [rax + disp8]`) immediately followed by `83 e1 fe` (`and ecx, -2`)
        if flag_off.is_none()
            && key_off.is_some()
            && tcode[i] == 0x8b
            && tcode[i + 1] == 0x48
            && tcode[i + 3] == 0x83
            && tcode[i + 4] == 0xe1
            && tcode[i + 5] == 0xfe
        {
            flag_off = Some(tcode[i + 2] as usize);
        }
    }

    Ok((
        techtree_off,
        buckets_off.ok_or("techtree_abil_buckets_offset not found")?,
        mask_off.ok_or("techtree_abil_mask_offset not found")?,
        key_off.ok_or("techtree_node_key_offset not found")?,
        flag_off.ok_or("techtree_node_flag_offset not found")?,
    ))
}

/// Extracts CPlayerWar3 game-result SyncInt offsets from JASS `RemovePlayer`:
/// `RemovePlayer` tail-jumps to `CPlayerWar3::RemovePlayer(this, gameResult)` which checks
/// `GetSyncInt(&player->gameResult) == PLAYER_GAME_RESULT_NEUTRAL (3)` before writing the new result.
fn extract_player_game_result_offsets(macho: &MachO, fn_remove_player: u64) -> Result<(u64, u64, u64, u64), String> {
    let code = macho
        .slice_va(fn_remove_player, 0x38)
        .ok_or("slice RemovePlayer failed")?;

    // Find tail jump `e9 <rel32>` to CPlayerWar3::RemovePlayer
    let mut inner_va = None;
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xe9 {
            let rel = read_i32(code, i + 1) as i64;
            let dst = (fn_remove_player as i64 + i as i64 + 5 + rel) as u64;
            if dst >= macho.text_sect_va && dst < macho.text_sect_va + macho.text_sect_size {
                inner_va = Some(dst);
                break;
            }
        }
    }
    let inner_va = inner_va.ok_or("CPlayerWar3::RemovePlayer tail-jump not found")?;
    let icode = macho
        .slice_va(inner_va, 0x90)
        .ok_or("slice CPlayerWar3::RemovePlayer failed")?;

    // Look for `leaq disp32(reg), %rbx` followed closely by `call GetSyncInt` and `cmpl $3, %eax` (83 f8 03)
    let mut game_result_ref_off = None;
    let mut get_sync_int_va = None;
    for i in 0..icode.len().saturating_sub(20) {
        // 48/49 8d <mod=10, reg=rbx(3)> <disp32>
        if (icode[i] == 0x48 || icode[i] == 0x49)
            && icode[i + 1] == 0x8d
            && (icode[i + 2] & 0xf8) == 0x98
        {
            let disp = read_u32(icode, i + 3) as u64;
            if (0x40..=0x600).contains(&disp) {
                // Search next 24 bytes for `e8 <rel32>` followed by `83 f8 03` (`cmp eax, 3`)
                let scan_end = (i + 26).min(icode.len().saturating_sub(8));
                for j in (i + 7)..scan_end {
                    if icode[j] == 0xe8
                        && icode[j + 5] == 0x83
                        && icode[j + 6] == 0xf8
                        && icode[j + 7] == 0x03
                    {
                        let rel = read_i32(icode, j + 1) as i64;
                        let dst = (inner_va as i64 + j as i64 + 5 + rel) as u64;
                        if dst >= macho.text_sect_va && dst < macho.text_sect_va + macho.text_sect_size {
                            game_result_ref_off = Some(disp);
                            get_sync_int_va = Some(dst);
                            break;
                        }
                    }
                }
                if game_result_ref_off.is_some() {
                    break;
                }
            }
        }
    }
    let game_result_ref_off =
        game_result_ref_off.ok_or("player_game_result_ref_offset not found in CPlayerWar3::RemovePlayer")?;
    let get_sync_int_va =
        get_sync_int_va.ok_or("GetSyncInt helper not found in CPlayerWar3::RemovePlayer")?;

    // Inspect GetSyncInt: `mov edx, [rdi + id1_off]` (8b 57 <d8>) and `mov eax, [rcx + val_off]` (8b 81 <d32> or 8b 41 <d8>)
    let scode = macho
        .slice_va(get_sync_int_va, 0x90)
        .ok_or("slice GetSyncInt failed")?;
    let mut id1_off = None;
    let mut val_off = None;
    for i in 0..scode.len().saturating_sub(6) {
        if id1_off.is_none() && scode[i] == 0x8b && scode[i + 1] == 0x57 {
            let d = scode[i + 2] as u64;
            if d <= 0x40 {
                id1_off = Some(d);
            }
        }
        // `8b 81 <disp32>` = mov eax, [rcx + disp32], right before `5d c3` (`pop rbp; ret`)
        if scode[i] == 0x8b && scode[i + 1] == 0x81 && scode[i + 6] == 0x5d {
            let d = read_u32(scode, i + 2) as u64;
            if (0x20..=0x400).contains(&d) {
                val_off = Some(d);
                break;
            }
        }
        if scode[i] == 0x8b && scode[i + 1] == 0x41 && scode[i + 3] == 0x5d {
            let d = scode[i + 2] as u64;
            if (0x20..=0x7f).contains(&d) {
                val_off = Some(d);
                break;
            }
        }
    }

    Ok((
        game_result_ref_off,
        id1_off.ok_or("sync_int_id1_offset not found in GetSyncInt")?,
        val_off.ok_or("sync_int_value_offset not found in GetSyncInt")?,
        get_sync_int_va,
    ))
}

/// Extracts CPlayerWar3 SyncInt `states[]` array base offset, stride, and gold/lumber divisor
/// dynamically from JASS `GetPlayerState(player, state)`.
/// Cross-verifies:
/// 1) Exact `call GetSyncInt` matching the helper resolved from `RemovePlayer`.
/// 2) Exact register chain for `base_off + state * stride` (no REX mismatch, signed imm8 bounds).
/// 3) `base_off == player_game_result_ref_offset` (state 0) and `stride >= sync_int_id1_offset + 8`.
/// 4) Exact `(state - 1) < 2` divisor register chain before `ret` (states 1=GOLD, 2=LUMBER -> /10).
fn extract_player_state_offsets(
    macho: &MachO,
    fn_get_player_state: u64,
    expected_get_sync_int_va: u64,
    expected_state0_base: u64,
    sync_int_id1_offset: u64,
) -> Option<(u64, u64, i32)> {
    let code = macho.slice_va(fn_get_player_state, 0x80)?;
    parse_player_state_code(
        code,
        fn_get_player_state,
        expected_get_sync_int_va,
        expected_state0_base,
        sync_int_id1_offset,
    )
}

fn parse_player_state_code(
    code: &[u8],
    fn_va: u64,
    expected_get_sync_int_va: u64,
    expected_state0_base: u64,
    sync_int_id1_offset: u64,
) -> Option<(u64, u64, i32)> {
    // Truncate scan at the function's first `ret` (`0xc3`) after prologue so we never bleed into next fn.
    let fn_end = code.iter().position(|&b| b == 0xc3).map(|p| p + 1).unwrap_or(code.len());
    let body = &code[..fn_end];
    if body.len() < 12 {
        return None;
    }

    // Iterate every candidate `call expected_get_sync_int_va` (`e8 <rel32>`) inside the function.
    let mut call_pos = 0usize;
    while call_pos + 5 <= body.len() {
        if body[call_pos] == 0xe8 {
            let rel = read_i32(body, call_pos + 1) as i64;
            let dst = (fn_va as i64 + call_pos as i64 + 5 + rel) as u64;
            if dst == expected_get_sync_int_va {
                if let Some(found) = validate_player_state_call(
                    body,
                    call_pos,
                    expected_state0_base,
                    sync_int_id1_offset,
                ) {
                    return Some(found);
                }
            }
        }
        call_pos += 1;
    }
    None
}

fn validate_player_state_call(
    body: &[u8],
    call_idx: usize,
    expected_state0_base: u64,
    sync_int_id1_offset: u64,
) -> Option<(u64, u64, i32)> {
    let pre_start = call_idx.saturating_sub(32);
    let pre = &body[pre_start..call_idx];

    // 1. Extract base offset & register-verified stride before `call GetSyncInt`.
    // Typical WC3 x86_64 sequence:
    //   48 8d 04 40              lea rax, [rax + rax*2]   (dst=0, ×3)
    //   48 8d 3c c1              lea rdi, [rcx + rax*8]   (idx=0 == mul_reg, scale=8 -> stride=24)
    //   48 81 c7 80 01 00 00     add rdi, 0x180           (base=0x180)
    let mut base_off: Option<u64> = None;
    let mut mul_reg: Option<(u8, u64)> = None; // (reg_id 0..15, factor)
    let mut lea_stride: Option<u64> = None;
    let mut imul_reg: Option<(u8, u64)> = None;

    let mut i = 0usize;
    while i < pre.len() {
        // `48 81 c7 <disp32>`: add rdi, imm32 (must be positive i32 in 0x40..=0x800)
        if i + 7 <= pre.len() && pre[i] == 0x48 && pre[i + 1] == 0x81 && pre[i + 2] == 0xc7 {
            let d = read_i32(pre, i + 3);
            if (0x40..=0x800).contains(&d) {
                base_off = Some(d as u64);
            }
            i += 7;
            continue;
        }
        // `48 83 c7 <imm8>`: add rdi, sign-extended imm8 -> accept ONLY positive 0x40..=0x7f
        if i + 4 <= pre.len() && pre[i] == 0x48 && pre[i + 1] == 0x83 && pre[i + 2] == 0xc7 {
            let d = pre[i + 3] as i8;
            if d >= 0x40 {
                base_off = Some(d as u64);
            }
            i += 4;
            continue;
        }
        // `48/49/4a/4b/4c/4d/4e/4f 8d <modrm> <sib> [disp8|disp32]`: lea r64, [base + idx*scale + disp]
        if i + 4 <= pre.len() && (0x48..=0x4f).contains(&pre[i]) && pre[i + 1] == 0x8d {
            let rex = pre[i];
            let rex_r = ((rex >> 2) & 1) << 3;
            let rex_x = ((rex >> 1) & 1) << 3;
            let rex_b = (rex & 1) << 3;
            let modrm = pre[i + 2];
            let md = modrm >> 6;
            let reg = ((modrm >> 3) & 7) | rex_r;
            let rm = modrm & 7;
            if rm == 4 && (md == 0 || md == 1 || md == 2) {
                let sib = pre[i + 3];
                let scale = 1u64 << (sib >> 6);
                let idx_r = ((sib >> 3) & 7) | rex_x;
                let base_r = (sib & 7) | rex_b;
                let disp_len = match md {
                    1 => 1usize,
                    2 => 4usize,
                    _ => 0usize,
                };
                if i + 4 + disp_len > pre.len() {
                    break;
                }
                // Step A: `lea dst, [src + src*scale]` (same full 4-bit reg, scale >= 2, md == 0)
                if md == 0 && base_r == idx_r && idx_r != 4 && scale >= 2 && reg != 7 {
                    mul_reg = Some((reg, 1 + scale));
                    i += 4;
                    continue;
                }
                // Step B: `lea rdi, [base + idx*scale (+ disp)]` (dst == rdi(7), idx != rsp(4))
                if reg == 7 && idx_r != 4 {
                    if let Some((mreg, factor)) = mul_reg {
                        if idx_r == mreg {
                            lea_stride = Some(factor * scale);
                        }
                    } else if let Some((ireg, s)) = imul_reg {
                        if idx_r == ireg && scale == 1 {
                            lea_stride = Some(s);
                        }
                    } else if scale == 1 {
                        // Direct unscaled index is invalid unless imul fed it
                    }
                    if md == 1 {
                        let d = pre[i + 4] as i8;
                        if d >= 0x40 {
                            base_off = Some(d as u64);
                        }
                    } else if md == 2 {
                        let d = read_i32(pre, i + 4);
                        if (0x40..=0x800).contains(&d) {
                            base_off = Some(d as u64);
                        }
                    }
                    i += 4 + disp_len;
                    continue;
                }
                i += 4 + disp_len;
                continue;
            }
        }
        // `48/49/4c/4d 6b <modrm> <imm8>`: imul r64, r64, sign-extended imm8
        if i + 4 <= pre.len() && matches!(pre[i], 0x48 | 0x49 | 0x4c | 0x4d) && pre[i + 1] == 0x6b && (pre[i + 2] >> 6) == 3 {
            let rex_r = ((pre[i] >> 2) & 1) << 3;
            let dst_reg = ((pre[i + 2] >> 3) & 7) | rex_r;
            let s = pre[i + 3] as i8;
            if (16..=64).contains(&s) && s % 8 == 0 {
                imul_reg = Some((dst_reg, s as u64));
            }
            i += 4;
            continue;
        }
        i += 1;
    }

    let base_off = base_off?;
    let stride = lea_stride?;
    // Cross-verify against state 0 (PLAYER_STATE_GAME_RESULT) and SyncIntRef size!
    if base_off != expected_state0_base {
        return None;
    }
    let min_stride = sync_int_id1_offset.checked_add(8)?;
    if !(16..=64).contains(&stride) || stride % 8 != 0 || stride < min_stride {
        return None;
    }

    // 2. Verify exact `(state - 1) < 2` gold/lumber divisor chain after `call GetSyncInt` (before `ret`).
    // Typical WC3 x86_64 sequence:
    //   8d 4b ff      leal -1(%rbx), %ecx        (cmp_reg = ecx(1))
    //   31 d2         xorl %edx, %edx
    //   83 f9 02      cmpl $2, %ecx              (matches cmp_reg == 1)
    //   0f 92 c2      setb %dl                   (flag_reg = edx(2))
    //   8d 0c d2      leal (%rdx,%rdx,8), %ecx   (base=idx=flag_reg(2), dst=div_reg(1), mult=9)
    //   83 c1 01      addl $1, %ecx              (matches div_reg(1), bias=+1 -> divisor=10)
    //   99 f7 f9      cltd; idivl %ecx           (matches div_reg(1))
    let post = body.get(call_idx + 5..)?;
    let mut cmp_reg: Option<u8> = None;
    let mut saw_cmp2 = false;
    let mut flag_reg: Option<u8> = None;
    let mut div_reg: Option<u8> = None;
    let mut lea_mult: Option<i32> = None;
    let mut add_bias: Option<i32> = None;
    let mut saw_idiv = false;

    let mut j = 0usize;
    while j < post.len() {
        if post[j] == 0xc3 {
            break;
        }
        // `8d <mod=01 reg=r32 rm=base> 0xff`: leal -1(rbase), rdst (verifies state - 1 offset)
        if cmp_reg.is_none()
            && j + 3 <= post.len()
            && post[j] == 0x8d
            && (post[j + 1] >> 6) == 1
            && (post[j + 1] & 7) != 4
            && post[j + 2] == 0xff
        {
            cmp_reg = Some((post[j + 1] >> 3) & 7);
            j += 3;
            continue;
        }
        // `83 f8..ff 02`: cmpl $2, cmp_reg
        if let Some(cr) = cmp_reg {
            if !saw_cmp2 && j + 3 <= post.len() && post[j] == 0x83 && post[j + 1] == (0xf8 | cr) && post[j + 2] == 0x02 {
                saw_cmp2 = true;
                j += 3;
                continue;
            }
        }
        // `0f 92 c0..c3`: setb r8 (al/cl/dl/bl -> low 3-bit reg 0..3)
        if saw_cmp2 && flag_reg.is_none() && j + 3 <= post.len() && post[j] == 0x0f && post[j + 1] == 0x92 && (0xc0..=0xc3).contains(&post[j + 2]) {
            flag_reg = Some(post[j + 2] & 7);
            j += 3;
            continue;
        }
        // `8d <mod=00 reg=div rm=4> <sib>`: leal (flag, flag, scale), div_reg
        if let Some(fr) = flag_reg {
            if lea_mult.is_none() && j + 3 <= post.len() && post[j] == 0x8d && (post[j + 1] & 0xc7) == 0x04 {
                let sib = post[j + 2];
                let scale = 1i32 << (sib >> 6);
                let base_r = sib & 7;
                let idx_r = (sib >> 3) & 7;
                if base_r == fr && idx_r == fr && scale >= 2 {
                    div_reg = Some((post[j + 1] >> 3) & 7);
                    lea_mult = Some(1 + scale);
                    j += 3;
                    continue;
                }
            }
        }
        // `83 c0..c7 <imm8>`: addl $imm8, div_reg (positive i8)
        if let Some(dr) = div_reg {
            if lea_mult.is_some() && add_bias.is_none() && j + 3 <= post.len() && post[j] == 0x83 && post[j + 1] == (0xc0 | dr) {
                let b = post[j + 2] as i8;
                if b > 0 {
                    add_bias = Some(b as i32);
                }
                j += 3;
                continue;
            }
            // `f7 f8..ff`: idivl div_reg
            if add_bias.is_some() && j + 2 <= post.len() && post[j] == 0xf7 && post[j + 1] == (0xf8 | dr) {
                saw_idiv = true;
                break;
            }
        }
        j += 1;
    }

    if !(saw_cmp2 && saw_idiv) {
        return None;
    }
    let divisor = lea_mult?.checked_add(add_bias?)?;
    if !(1..=100).contains(&divisor) {
        return None;
    }
    Some((base_off, stride, divisor))
}

// MARK: - Byte Slice Helpers

#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn read_fixed_cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let first = needle[0];
    let mut pos = 0;
    let limit = hay.len() - needle.len();
    while pos <= limit {
        let rel = hay[pos..=limit].iter().position(|&b| b == first)?;
        let idx = pos + rel;
        if &hay[idx..idx + needle.len()] == needle {
            return Some(idx);
        }
        pos = idx + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs only on a Mac with Warcraft III installed at the default path; skipped elsewhere (CI).
    #[test]
    fn dynamic_scanner_against_installed_wc3() {
        let wc3 = "/Applications/Warcraft III/_retail_/x86_64/Warcraft III.app/Contents/MacOS/Warcraft III";
        if !std::path::Path::new(wc3).exists() {
            return;
        }
        let off = scan_warcraft_binary(wc3).expect("dynamic scanner failed on installed WC3");
        println!("Dynamic scan completed in {}ms: {}", off.scan_ms, off.summary());

        assert_eq!(off.rva_fp_get_unit_type_id, 0x1e95241);
        assert_eq!(off.rva_fp_cunit_rtti, 0x1c33b90);
        assert_eq!(off.rva_cunit_vtable, 0x2238818);
        assert_eq!(off.rva_object_table_ptr, 0x22c68a0);
        assert_eq!(off.rva_game_war3_ptr, 0x22c8750);
        assert_eq!(off.rva_unit_pool_ptr, 0x22c9cc8);
        assert_eq!(off.expected_unit_size, 0x950);
        assert_eq!(off.game_local_player_offset, 0x2654);
        assert_eq!(off.game_player_count_offset, 0x26c0);
        assert_eq!(off.game_player_array_offset, 0x26c8);
        assert_eq!(off.game_start_loc_table_offset, 0x27b0);
        assert_eq!(off.player_start_loc_idx_offset, 0x4e8);
        assert_eq!(off.player_slot_state_offset, 0x4f0);
        assert_eq!(off.player_game_result_ref_offset, 0x180);
        assert_eq!(off.player_states_base_offset, Some(0x180));
        assert_eq!(off.player_state_stride, 0x18);
        assert_eq!(off.player_resource_divisor, 10);
        assert_eq!(off.sync_int_id1_offset, 0x0c);
        assert_eq!(off.sync_int_value_offset, 0xd0);
        assert_eq!(off.player_techtree_offset, 0x638);
        assert_eq!(off.techtree_abil_buckets_offset, 0x80);
        assert_eq!(off.techtree_abil_mask_offset, 0x90);
        assert_eq!(off.techtree_node_key_offset, 0x28);
        assert_eq!(off.techtree_node_flag_offset, 0x2c);
        assert_eq!(off.unit_type_id_offset, 0x70);
        assert_eq!(off.unit_owner_offset, 0x1c4);
        assert_eq!(off.unit_hidden_offset, 0x38);
        assert_eq!(off.unit_hidden_mask, 0x01);
        assert_eq!(off.unit_dead_offset, 0x1c9);
        assert_eq!(off.unit_dead_mask, 0x01);
        assert_eq!(off.unit_illusion_offset, 0x1cb);
        assert_eq!(off.unit_illusion_mask, 0x40);
        assert_eq!(off.unit_pos_ref_offset, 0x498);
        assert_eq!(off.unit_ability_head_offset, 0x6f0);
        assert_eq!(off.unit_inventory_ptr_offset, 0x758);
        assert_eq!(off.unit_vertex_color_offset, 0x914);
        assert_eq!(off.inv_slot_count_offset, 0xd0);
        assert_eq!(off.inv_slots_array_offset, 0xd8);

        assert_eq!(off.game_war3_decrypt.eval(0xf59488586529eb6b), 0);
        assert!(!off.unit_pool_decrypt.ops.is_empty());
    }

    #[test]
    fn player_state_extractor_validates_bytes_and_rejects_bad_target() {
        // Exact x86_64 instruction bytes from macOS WC3 GetPlayerState (0x100950080..0x1009500c6)
        let bytes: &[u8] = &[
            0x55, 0x48, 0x89, 0xe5, 0x53, 0x50, 0x89, 0xf3,
            0xe8, 0xa3, 0x44, 0xfd, 0xff, 0x48, 0x89, 0xc1,
            0x31, 0xc0, 0x48, 0x85, 0xc9, 0x74, 0x46, 0x83,
            0xfb, 0x19, 0x77, 0x41, 0x89, 0xd8, 0x48, 0x8d,
            0x04, 0x40, 0x48, 0x8d, 0x3c, 0xc1, 0x48, 0x81,
            0xc7, 0x80, 0x01, 0x00, 0x00, 0xe8, 0xae, 0x91,
            0x72, 0xff, 0x8d, 0x4b, 0xff, 0x31, 0xd2, 0x83,
            0xf9, 0x02, 0x0f, 0x92, 0xc2, 0x8d, 0x0c, 0xd2,
            0x83, 0xc1, 0x01, 0x99, 0xf7, 0xf9, 0xc3,
        ];
        assert_eq!(
            parse_player_state_code(bytes, 0x100950080, 0x100079260, 0x180, 0x0c),
            Some((0x180, 0x18, 10))
        );
        // Wrong GetSyncInt target must be rejected
        assert_eq!(parse_player_state_code(bytes, 0x100950080, 0x100079999, 0x180, 0x0c), None);
        // Mismatched state-0 base (RemovePlayer vs GetPlayerState) must be rejected
        assert_eq!(parse_player_state_code(bytes, 0x100950080, 0x100079260, 0x198, 0x0c), None);
        // Stride smaller than sync_int_id1_offset + 8 must be rejected
        assert_eq!(parse_player_state_code(bytes, 0x100950080, 0x100079260, 0x180, 0x14), None);
        // Truncated function without idiv must be rejected
        assert_eq!(parse_player_state_code(&bytes[..52], 0x100950080, 0x100079260, 0x180, 0x0c), None);

        // REX.B mismatch (`49 8d 04 40` -> lea rax, [r8 + rax*2] is NOT ×3!) must be rejected
        let mut bad_rex = bytes.to_vec();
        bad_rex[30] = 0x49;
        assert_eq!(parse_player_state_code(&bad_rex, 0x100950080, 0x100079260, 0x180, 0x0c), None);

        // Negative disp8 (`48 83 c7 80` = add rdi, -128) must be rejected
        let mut neg_imm8 = bytes.to_vec();
        neg_imm8[38] = 0x48;
        neg_imm8[39] = 0x83;
        neg_imm8[40] = 0xc7;
        neg_imm8[41] = 0x80;
        neg_imm8[42] = 0x90;
        neg_imm8[43] = 0x90;
        neg_imm8[44] = 0x90;
        assert_eq!(parse_player_state_code(&neg_imm8, 0x100950080, 0x100079260, 0x80, 0x0c), None);

        // Missing `leal -1(%rbx), %ecx` (`state - 1 < 2` predicate) must be rejected
        let mut no_pred = bytes.to_vec();
        no_pred[50] = 0x90;
        no_pred[51] = 0x90;
        no_pred[52] = 0x90;
        assert_eq!(parse_player_state_code(&no_pred, 0x100950080, 0x100079260, 0x180, 0x0c), None);

        // Early `ret` (`0xc3`) before `idiv` must stop scanning and reject
        let mut early_ret = bytes.to_vec();
        early_ret[60] = 0xc3;
        assert_eq!(parse_player_state_code(&early_ret, 0x100950080, 0x100079260, 0x180, 0x0c), None);
    }
}
