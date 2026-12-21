//! 多进程每步的 patch 数组 all-gather。
//!
//! 分片是**全局连续的块区间**（[`super::partition::BlockInventory::split`]），所以各 rank 的
//! 局部 patch 数组按 rank 顺序拼起来就是全局 patch 顺序：这里不做全局索引重排，也不要求调用方
//! 知道别的 rank 的块。root 先 gather 再 broadcast，所有 rank 拿到同一份全局数组。
//!
//! 只传 byte 接口；`f64`/`bool` 的帧编码在 `colm-spmd` 里。0.1° 全球的每步数组约 0.3 GB，
//! 实测 tianhe 两节点 TCP 40 Gb/s，gather+broadcast 约 0.12 s，相对每步 5–11 s 可接受。

use anyhow::{ensure, Context, Result};

use colm_spmd::{decode_bools, decode_f64s, encode_bools, encode_f64s, Comms};

/// 一个 rank 的 patch 数组交换端。
pub struct PatchExchange {
    comms: Comms,
    patch_offset: usize,
    local_patches: usize,
    global_patches: usize,
}

impl PatchExchange {
    /// `patch_offset` 是本 rank 第一个 patch 的全局下标；连续分片下它等于前面所有 rank 的 patch 数。
    pub fn new(
        comms: Comms,
        patch_offset: usize,
        local_patches: usize,
        global_patches: usize,
    ) -> Result<Self> {
        ensure!(
            patch_offset
                .checked_add(local_patches)
                .is_some_and(|end| end <= global_patches),
            "rank patch range {patch_offset}..{} exceeds the global patch count {global_patches}",
            patch_offset + local_patches
        );
        ensure!(
            global_patches >= local_patches,
            "a rank has {local_patches} patches but the global count is only {global_patches}"
        );
        Ok(Self {
            comms,
            patch_offset,
            local_patches,
            global_patches,
        })
    }

    pub fn patch_offset(&self) -> usize {
        self.patch_offset
    }

    pub fn local_patches(&self) -> usize {
        self.local_patches
    }

    pub fn global_patches(&self) -> usize {
        self.global_patches
    }

    /// 所有 rank 的 `f64` 数组按全局 patch 顺序拼成一份，所有 rank 都拿到同样的结果。
    pub fn all_gather_f64(&mut self, local: &[f64]) -> Result<Vec<f64>> {
        ensure!(
            local.len() == self.local_patches,
            "all_gather_f64 got {} values for {} local patches",
            local.len(),
            self.local_patches
        );
        let gathered = self.comms.gather(&encode_f64s(local))?;
        let global = self.comms.broadcast(gathered.as_deref())?;
        let values = decode_f64s(&global).context("a gathered f64 array is malformed")?;
        ensure!(
            values.len() == self.global_patches,
            "all-gather returned {} f64 values, expected {}",
            values.len(),
            self.global_patches
        );
        Ok(values)
    }

    /// Batch multiple local-patch-sized `f64` arrays into a single TCP gather + broadcast round-trip.
    pub fn all_gather_f64_multi(&mut self, arrays: &[&[f64]]) -> Result<Vec<Vec<f64>>> {
        if arrays.is_empty() {
            return Ok(Vec::new());
        }
        for (idx, slice) in arrays.iter().enumerate() {
            ensure!(
                slice.len() == self.local_patches,
                "all_gather_f64_multi array {idx} has {} values for {} local patches",
                slice.len(),
                self.local_patches
            );
        }
        let n_arr = arrays.len();
        let mut local_buf = Vec::with_capacity(8 + n_arr * self.local_patches * 8);
        let local_u64 = u64::try_from(self.local_patches).context("local_patches fits u64")?;
        local_buf.extend_from_slice(&local_u64.to_le_bytes());
        for slice in arrays {
            for &val in *slice {
                local_buf.extend_from_slice(&val.to_le_bytes());
            }
        }
        let gathered = self.comms.gather(&local_buf)?;
        let global = self.comms.broadcast(gathered.as_deref())?;

        let mut out: Vec<Vec<f64>> = (0..n_arr)
            .map(|_| Vec::with_capacity(self.global_patches))
            .collect();
        let mut pos = 0usize;
        for _rank in 0..self.comms.size() {
            ensure!(
                pos + 8 <= global.len(),
                "all_gather_f64_multi truncated at rank header"
            );
            let count = usize::try_from(u64::from_le_bytes(
                global[pos..pos + 8].try_into().expect("8 bytes"),
            ))
            .context("rank patch count fits usize")?;
            pos += 8;
            let bytes_needed = count
                .checked_mul(n_arr)
                .and_then(|v| v.checked_mul(8))
                .context("byte count overflow")?;
            ensure!(
                pos + bytes_needed <= global.len(),
                "all_gather_f64_multi truncated in rank body"
            );
            for slot in &mut out {
                for _ in 0..count {
                    let arr: [u8; 8] = global[pos..pos + 8].try_into().expect("8 bytes");
                    slot.push(f64::from_le_bytes(arr));
                    pos += 8;
                }
            }
        }
        ensure!(
            pos == global.len(),
            "all_gather_f64_multi has {} trailing bytes",
            global.len() - pos
        );
        for (idx, slot) in out.iter().enumerate() {
            ensure!(
                slot.len() == self.global_patches,
                "all_gather_f64_multi array {idx} gathered {} values, expected {}",
                slot.len(),
                self.global_patches
            );
        }
        Ok(out)
    }

    /// 同 [`PatchExchange::all_gather_f64`]，用于 `included`/掩膜这类布尔数组。
    pub fn all_gather_bools(&mut self, local: &[bool]) -> Result<Vec<bool>> {
        ensure!(
            local.len() == self.local_patches,
            "all_gather_bools got {} values for {} local patches",
            local.len(),
            self.local_patches
        );
        let gathered = self.comms.gather(&encode_bools(local))?;
        let global = self.comms.broadcast(gathered.as_deref())?;
        let values = decode_bools(&global).context("a gathered bool array is malformed")?;
        ensure!(
            values.len() == self.global_patches,
            "all-gather returned {} bool values, expected {}",
            values.len(),
            self.global_patches
        );
        Ok(values)
    }

    /// 不定长字节数组 all-gather：调用方自己带长度前缀（一般用途）。
    pub fn all_gather_bytes(&mut self, local: &[u8]) -> Result<Vec<u8>> {
        let gathered = self.comms.gather(local)?;
        self.comms.broadcast(gathered.as_deref())
    }

    /// 只把各 rank 的字节收给 root，worker 返回 `None`。
    ///
    /// history 到期的原始累加器在 0.1° 全球是 31 GB 量级；旧路径先 gather 再 broadcast，
    /// 会把整份全局累加器发给每个 rank，既超过 `colm-spmd` 的 16 GiB 单帧上限，也浪费
    /// 了 8 倍的网络/内存。只有 root 要写文件，worker 收到 `None` 即可继续。
    pub fn gather_bytes(&mut self, local: &[u8]) -> Result<Option<Vec<u8>>> {
        self.comms.gather(local)
    }

    pub fn rank(&self) -> usize {
        self.comms.rank()
    }

    pub fn size(&self) -> usize {
        self.comms.size()
    }

    pub fn is_root(&self) -> bool {
        self.comms.is_root()
    }

    pub fn comms_mut(&mut self) -> &mut Comms {
        &mut self.comms
    }

    pub fn into_comms(self) -> Comms {
        self.comms
    }
}

#[cfg(test)]
#[path = "exchange_tests.rs"]
mod exchange_tests;
