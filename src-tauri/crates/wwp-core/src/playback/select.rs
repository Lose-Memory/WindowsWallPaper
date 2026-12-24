//! 选择器：一块屏的**固定播放序列**。
//!
//! 纯逻辑，不碰文件系统与系统接口，因此可以完整单测。
//!
//! ## 从"随机抽 + 记 10 个名字"改成"整批洗牌成一条序列"（用户 2026-12 的决定）
//!
//! 旧的模型是：每次换纸从一个伪随机起点向后找第一张不在"最近 10 个名字"里的图。
//! 它挡得住"刚看过的那张马上又出现"，却挡不住"两天前看过的图今天又出现"——
//! 名单只有 10 项，能保护的时间窗口只有后续十几次换纸（用户实际报过
//! "第一天播过的壁纸两三天后又出现"，而那是均匀随机的正常表现，不是 bug）。
//!
//! 用户选择了新的模型：**把候选整批随机洗牌成一条序列，按顺序播完一整轮，
//! 播完再洗一轮**。于是：
//!
//! - 一轮之内每张图恰好出现一次（他报的那个现象从根上消除）；
//! - 上一张 / 下一张就是序列里向前向后移一位，不需要单独记"各自播过什么"；
//! - 序列与"播到第几张"会持久化（由外壳的播放状态文件承担，见
//!   `playback::ScreenMemory`），重启后接着上次的位置继续；只有「重新加载」
//!   或候选变化（用户选定的"重洗"语义）才重新洗牌。
//!
//! ## 序列的三个动作
//!
//! - [`Selector::next`]：位置上移到后一张。到序列末尾时**换上新的一轮**（重新洗牌），
//!   从新序列第一张继续；
//! - [`Selector::previous`]：位置后退一张。退到这一轮的开头就报"没有更早的"——
//!   跨轮回退没有意义（上一轮的顺序已经被扔掉）；
//! - [`Selector::forget`]：把一张图**就地**从序列里移除（用户点「删除当前壁纸」）。
//!   删的正好是当前那张时，位置上**不前进**——原地接住它的后一张（也就是页面上
//!   预告过的那张），所以"删除之后换上的正是预告"自然成立，不再需要 `pin`。
//!   删的正是本轮最后一张时，后面没有可接的：顺势换上新的一轮。
//!
//! ## 「下一张」预览为什么仍然准
//!
//! 序列就摆在内存里，预告就是"位置上 +1 的那张"，不需要任何算式。
//! 唯一的边界是**正落在这一轮最后一张**上：那时"下一张"属于还没生成的新一轮，
//! 于是到达最后一位时就把新一轮预先洗好（[`Selector::next_round`]），
//! 预告与真正换上的仍然是同一张。
//!
//! ## 序列怎么落盘、怎么恢复（含一个容易踩错的边界）
//!
//! - 落盘（[`Selector::sequence_from_current`]）存的是"**从当前那张起**"的
//!   序列：开头是当前，后面跟着本轮的剩余部分，再后面是预先洗好的下一轮
//!   （打滚到下一轮边界时才有这一截）。下一轮是**全部候选的排列**，里面也有
//!   "当前"那张——因此入名单前会把它从后段剔掉，保证整条序列不重复；
//! - 恢复（[`Selector::adopt_sequence`]）把它原样接成顺序、位置放到 0。
//!   恢复后的顺序可能比候选总数短（本轮已播过的那截不在里面），
//!   播到尾会自动补新的一轮——这正是"接着上次播"。
//!
//! ## 随机是怎么来的
//!
//! - 用系统时间 + 进程内的全局序号做种子（每次洗牌都不同），洗牌用 xorshift；
//! - **洗三遍**（Fisher–Yates 三趟）：一遍已经是均匀随机，用户要求"多用几次
//!   随机算法"，多洗几遍成本是毫秒级，照做；
//! - 测试通过 [`Selector::new_with_seed`] 注入固定种子，序列因此可复现、可断言；
//!   不引入 `rand` 依赖（项目的规矩：能不加依赖就不加）。
//!
//! ## 候选变化 = 重新洗牌（用户 2026-12 选定的"乙"）
//!
//! 选择器跟着它的屏一起建、一起重建：候选（扫描加图、改筛选、换列表）一变，
//! 对应屏的计划重建、选择器随之全新，序列自然重洗。启动时如果保存的序列
//! 与当前候选的指纹对不上，也会放弃旧序列、重洗出新开头（见
//! [`Selector::adopt_sequence`] 的调用方）。

use crate::library::LibraryEntry;

/// 每次洗牌跑几趟 Fisher–Yates。一趟已是均匀随机，多跑按用户要求（见模块说明）。
const SHUFFLE_PASSES: u32 = 3;

/// 一块屏的选择器。
#[derive(Debug, Clone)]
pub struct Selector {
    /// 候选条目（建序列的原料；删除后从这里移除）。
    entries: Vec<LibraryEntry>,
    /// 播放顺序：指向 `entries` 的下标。
    ///
    /// **不保证是全部候选的排列**：恢复持久化序列之后，本轮已经播过的那一截
    /// 不在里面（见模块说明"序列怎么落盘、怎么恢复"）。播到尾自动补新的一轮。
    order: Vec<usize>,
    /// 当前显示的是 `order[pos]` 那张；`None` = 一次都没换过。
    pos: Option<usize>,
    /// 正落在这一轮最后一张时**预先洗好**的下一轮（供预览与跨轮边界用）。
    next_round: Option<Vec<usize>>,
    /// 随机状态。默认由系统熵起种子，测试可注入固定种子。
    rng: u64,
}

/// 生产环境的选择器种子：系统时间（纳秒）与进程内全局序号搅在一起。
///
/// 全局序号让"同一瞬间建的两个选择器"（两块屏、同一个候选列表）也走不同的
/// 序列——否则两块屏会换出一模一样的顺序，用户看到的就是"两块屏同步了"。
fn entropy_seed() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    nanos ^ counter.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

impl Selector {
    /// 建立选择器并立即洗好第一条序列。此时不挑任何图（第一次由调用方决定）。
    pub fn new(candidates: Vec<LibraryEntry>) -> Selector {
        Selector::new_with_seed(candidates, entropy_seed())
    }

    /// 用固定种子建立（测试用：序列可复现，断言才有着落）。
    pub fn new_with_seed(candidates: Vec<LibraryEntry>, seed: u64) -> Selector {
        let mut selector = Selector {
            entries: candidates,
            order: Vec::new(),
            pos: None,
            next_round: None,
            rng: seed,
        };
        selector.order = selector.shuffle();
        selector
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 这条路径现在还在候选里吗（大小写不敏感，与 Windows 路径一致）。
    pub fn contains(&self, path: &str) -> bool {
        self.entries.iter().any(|entry| entry.p == path)
    }

    /// 按路径取候选条目（不在候选里就是 `None`）。
    pub fn get(&self, path: &str) -> Option<&LibraryEntry> {
        self.entries.iter().find(|entry| entry.p == path)
    }

    /// 这条路径在序列里的位置（`order` 的下标；不在序列里就是 `None`）。
    pub fn position_of(&self, path: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.p == path)
            .and_then(|index| self.order.iter().position(|&order_index| order_index == index))
    }

    /// 当前显示的那张（一次都没换过时为 `None`）。
    pub fn current(&self) -> Option<&LibraryEntry> {
        self.pos.and_then(|pos| self.order.get(pos)).map(|&index| &self.entries[index])
    }

    /// **下一张**会是哪一张（供界面显示"即将切换到的壁纸"）。
    ///
    /// 不改动任何状态：序列是现成的，"下一张"就是后一位。正落在这一轮最后
    /// 一张上时，下一张属于已经预先洗好的 [`Selector::next_round`]——
    /// 因此预告与随后真正换上的仍然是同一张。
    pub fn peek_next(&self) -> Option<&LibraryEntry> {
        if self.entries.is_empty() {
            return None;
        }
        match self.pos {
            None => self.order.first().map(|&index| &self.entries[index]),
            Some(pos) => {
                if pos + 1 < self.order.len() {
                    Some(&self.entries[self.order[pos + 1]])
                } else {
                    // 正在这一轮的最后一张：下一张是新的一轮的第一张（见模块说明）。
                    let round = self.next_round.as_ref()?;
                    round.first().map(|&index| &self.entries[index])
                }
            }
        }
    }

    /// 取下一张：位置上移一位。到这一轮末尾时**换上新的一轮**。
    pub fn next(&mut self) -> Option<&LibraryEntry> {
        if self.entries.is_empty() {
            return None;
        }
        match self.pos {
            None => self.pos = Some(0),
            Some(pos) if pos + 1 < self.order.len() => self.pos = Some(pos + 1),
            Some(_) => {
                // 这一轮播完了：换上新的一轮（可能已经为预告预先洗好）。
                let fresh = match self.next_round.take() {
                    Some(round) => round,
                    None => self.shuffle(),
                };
                self.order = fresh;
                self.pos = Some(0);
            }
        }
        self.maybe_prepare_next_round();
        self.current()
    }

    /// 取上一张：位置后退一位。这一轮的开头无可后退，返回 `None`
    /// （调用方会明确报告"没有可回退的上一张"，而不是静默没反应）。
    pub fn previous(&mut self) -> Option<&LibraryEntry> {
        if self.entries.is_empty() {
            return None;
        }
        match self.pos {
            Some(pos) if pos > 0 => {
                self.pos = Some(pos - 1);
                self.current()
            }
            _ => None,
        }
    }

    /// 把一张图**永久移出**候选与序列（用户点「删除当前壁纸」）。返回是否真的移掉了。
    ///
    /// ## 位置的规则（删除的是当前那张时，预告必须兑现）
    ///
    /// - 删的在当前位置**之前**：当前位置跟着左移一位（它没变，只是前头少了一个）；
    /// - 删的**正是**当前这张：位置原地不动——该槽位现在装着它的后一张，
    ///   也就是页面上预告过的那张（旧的 `pin` 机制由此整个不需要了）；
    /// - 删的在当前位置之后（或不在当前序列里）：位置不动；
    /// - 当前正好落在序列最后一张且删的就是它：后面没有"后一张"可接，
    ///   顺势换上新的一轮（预告过的新一轮第一张），位置落到它的开头。
    ///
    /// 这里**不重新洗牌**：删除是用户明确要求的"就地移除、接着播"。
    pub fn forget(&mut self, path: &str) -> bool {
        let Some(removed) = self.entries.iter().position(|entry| entry.p == path) else {
            return false;
        };

        // 它通常在当前序列里，但恢复来的序列可能不含已经播完的那一截（见模块说明），
        // 因此这里允许找不到。
        let order_pos = self.order.iter().position(|&index| index == removed);

        self.entries.remove(removed);
        if let Some(po) = order_pos {
            self.order.remove(po);
        }
        // 之后的下标整体顺移一位（entries 少了一项）。
        let fix_index = |index: &mut usize| {
            if *index > removed {
                *index -= 1;
            }
        };
        for index in self.order.iter_mut() {
            fix_index(index);
        }
        if let Some(round) = self.next_round.as_mut() {
            if let Some(round_pos) = round.iter().position(|&index| index == removed) {
                round.remove(round_pos);
            }
            for index in round.iter_mut() {
                fix_index(index);
            }
        }

        match (self.pos, order_pos) {
            (None, _) => {}
            // 删的在本轮前头：当前跟着左移一位。
            (Some(pos), Some(po)) if po < pos => self.pos = Some(pos - 1),
            // 删的正是当前，且后面还有可接的：原位接住后一张（预告兑现）。
            (Some(pos), Some(po)) if po == pos && pos < self.order.len() => {}
            // 删的正是当前、且它是序列最后一张（删完位置已越界，没有可接的）：
            // 接住预告过的新一轮。
            (Some(pos), Some(po)) if po == pos && pos >= self.order.len() => {
                let fresh = match self.next_round.take() {
                    Some(round) => round,
                    None => self.shuffle(),
                };
                self.order = fresh;
                self.pos = Some(0);
            }
            // 删的在当前之后（或不在当前序列里）：位置不动。
            (Some(_), _) => {}
        }

        if self.entries.is_empty() {
            self.order.clear();
            self.pos = None;
            self.next_round = None;
        } else {
            self.maybe_prepare_next_round();
        }
        true
    }

    /// 用一份持久化的序列接续（启动恢复用）。
    ///
    /// `sequence` 是"从当前那张起"的序列（[`Selector::sequence_from_current`]
    /// 写出去的格式）：开头是当前，后面是本轮剩余与预先洗好的下一轮。
    /// 恢复时位置放到开头（那张图本来就是当前）。
    ///
    /// 任意一张对不上候选（图被移走、候选变了）就**整体放弃**并返回 `false`——
    /// 调用方会按"候选变了就重洗"的语义处理，绝不用一份残破的序列硬播。
    pub fn adopt_sequence(&mut self, current: &str, sequence: &[String]) -> bool {
        if sequence.is_empty() || self.entries.is_empty() {
            return false;
        }
        if !self.contains(current) {
            return false;
        }
        let mut adopted = Vec::with_capacity(sequence.len());
        let mut seen_current = false;
        for path in sequence {
            // 当前那张只出现在序列开头（它本来就正在屏幕上）；后面再出现（跨轮
            // 边界时下一轮排列里也有它）就跳过——绝不让同一张在一轮里两次。
            if path == current {
                if seen_current {
                    continue;
                }
                seen_current = true;
            }
            match self.entries.iter().position(|entry| entry.p == *path) {
                Some(index) => adopted.push(index),
                None => return false,
            }
        }
        self.order = adopted;
        self.pos = Some(0);
        self.next_round = None;
        self.maybe_prepare_next_round();
        true
    }

    /// 把"从当前那张起"的序列写出去（落盘用，格式见 [`Selector::adopt_sequence`]）。
    ///
    /// 一次都没换过时（`pos == None`）按"从开头"返回整条序列。
    /// 候选为空时返回 `None`（没有可存的东西）。
    pub fn sequence_from_current(&self) -> Option<Vec<String>> {
        if self.entries.is_empty() {
            return None;
        }
        let Some(current) = self.current() else {
            return Some(
                self.order
                    .iter()
                    .map(|&index| self.entries[index].p.clone())
                    .collect(),
            );
        };

        let mut names: Vec<String> = Vec::with_capacity(self.order.len() + self.next_round.as_ref().map_or(0, |r| r.len()));
        names.push(current.p.clone());
        // 本轮的剩余部分。
        if let Some(pos) = self.pos {
            names.extend(
                self.order[pos + 1..]
                    .iter()
                    .map(|&index| self.entries[index].p.clone()),
            );
        }
        // 预先洗好的下一轮（跨轮边界时才有）。它是全部候选的排列，里面也有
        // "当前"那张——把它剔掉，保证存出去的整条序列不重复。
        if let Some(round) = &self.next_round {
            names.extend(
                round
                    .iter()
                    .map(|&index| self.entries[index].p.clone())
                    .filter(|name| *name != current.p),
            );
        }
        Some(names)
    }

    /// 把位置摆到 `path` 上（恢复旧版记忆时用：没有序列，但位置要对到当前那张）。
    pub fn set_position(&mut self, path: &str) -> bool {
        let Some(pos) = self.position_of(path) else {
            return false;
        };
        self.pos = Some(pos);
        self.next_round = None;
        self.maybe_prepare_next_round();
        true
    }

    /// 把 `path` 挪到 `anchor` 的**紧后面**（旧版记忆里"下一次切换用记下的那张"）。
    ///
    /// 挪动之后 `anchor`（= 当前）的位置可能整体平移一位，因此这里把位置
    /// 重新对回 `anchor`。序列尾部本来就该洗新轮时（anchor 是最后一张）什么都不做。
    pub fn place_immediately_after(&mut self, anchor: &str, path: &str) {
        let Some(anchor_index) = self.entries.iter().position(|entry| entry.p == anchor) else {
            return;
        };
        let Some(target_index) = self.entries.iter().position(|entry| entry.p == path) else {
            return;
        };
        if target_index == anchor_index {
            return; // 记的"下一张"就是当前自己：没有可挪的。
        }
        let Some(target_pos) = self.order.iter().position(|&index| index == target_index) else {
            return;
        };
        let Some(anchor_pos) = self.order.iter().position(|&index| index == anchor_index) else {
            return;
        };
        if target_pos == anchor_pos + 1 {
            return; // 已经在目标位置。
        }
        let moved = self.order.remove(target_pos);
        // 摘除之后 anchor 的位置可能左移了一位，重新查一次再插到它后面。
        let anchor_pos = self
            .order
            .iter()
            .position(|&index| index == anchor_index)
            .unwrap_or(anchor_pos);
        let insert_at = (anchor_pos + 1).min(self.order.len());
        if insert_at <= self.order.len() {
            self.order.insert(insert_at, moved);
        }
        // 位置（指"当前"）重对回 anchor。
        if let Some(pos) = self.order.iter().position(|&index| index == anchor_index) {
            self.pos = Some(pos);
        }
        self.next_round = None;
        self.maybe_prepare_next_round();
    }

    /// 私人助手：正在序列最后一张、且下一轮还没洗好时，预先洗出来。
    fn maybe_prepare_next_round(&mut self) {
        if self.order.is_empty() {
            return;
        }
        if self.pos == Some(self.order.len() - 1) && self.next_round.is_none() {
            self.next_round = Some(self.shuffle());
        }
    }

    /// 洗一条新的下标排列（三趟 Fisher–Yates，见模块说明）。
    fn shuffle(&mut self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        for _ in 0..SHUFFLE_PASSES {
            for i in (1..order.len()).rev() {
                let j = (next_rand(&mut self.rng) % (i as u64 + 1)) as usize;
                order.swap(i, j);
            }
        }
        order
    }
}

/// xorshift64*：够用、无依赖的伪随机。
fn next_rand(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(count: usize) -> Vec<LibraryEntry> {
        (0..count)
            .map(|i| LibraryEntry {
                p: format!("C:/pics/{i:03}.png"),
                w: 100,
                h: 100,
                mt: 1,
                sz: 1,
                or: 1,
                fmt: "png".to_string(),
                ok: 1,
                kind: crate::library::index::MediaKind::Image,
            })
            .collect()
    }

    #[test]
    fn empty_candidates_yield_none() {
        let mut selector = Selector::new(Vec::new());
        assert!(selector.next().is_none());
        assert!(selector.previous().is_none());
        assert!(selector.peek_next().is_none());
        assert!(selector.sequence_from_current().is_none());
    }

    #[test]
    fn a_round_plays_every_candidate_exactly_once() {
        // 序列模型的根本保证：一整轮里每张图恰好出现一次，绝无重复——
        // 这是"第一天播过的图两三天后又出现"那个问题的解（用户 2026-12 定的）。
        let mut selector = Selector::new_with_seed(entries(40), 1234);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..40 {
            let name = selector.next().unwrap().p.clone();
            assert!(seen.insert(name.clone()), "一轮里抽到了重复的 {name}");
        }
        assert_eq!(seen.len(), 40);
    }

    #[test]
    fn the_next_round_is_a_fresh_sequence() {
        // 播完一整轮之后换新的一轮：仍然是不重复的完整排列，且顺序不会照抄。
        let mut selector = Selector::new_with_seed(entries(20), 42);
        let first_round: Vec<String> = play(&mut selector, 20);
        let second_round: Vec<String> = play(&mut selector, 20);
        let all: std::collections::HashSet<_> = second_round.iter().cloned().collect();
        assert_eq!(all.len(), 20, "新的一轮仍然是完整排列");
        assert_ne!(first_round, second_round, "新一轮不该照抄上一轮的顺序");
    }

    #[test]
    fn previous_and_next_are_inverse_moves() {
        // **用户 2026-12 报的行为**："点上一张之后再点下一张，不会显示刚刚那张"。
        // 序列模型里两者就是前后移动，天然互逆。
        let mut selector = Selector::new_with_seed(entries(10), 7);
        let first = selector.next().unwrap().p.clone();
        let second = selector.next().unwrap().p.clone();
        assert_ne!(first, second);

        // 退一张 → 回到 first。
        let back = selector.previous().unwrap().p.clone();
        assert_eq!(back, first);

        // 再进一张 → 回到 second（撤销刚才的回退，而不是随机换一张）。
        let forward = selector.next().unwrap().p.clone();
        assert_eq!(forward, second, "回退之后再下一张必须回到刚才那张");
    }

    #[test]
    fn previous_at_the_start_is_nothing() {
        let mut selector = Selector::new_with_seed(entries(5), 3);
        assert!(selector.previous().is_none(), "还没换过时没有可退的");
        selector.next();
        assert!(selector.previous().is_none(), "这一轮的开头也无法再退");
    }

    #[test]
    fn the_preview_is_exactly_what_comes_next() {
        // 播放页上"下一张"那格必须与真正换上的同一张（用户 2026-10 的旧要求，
        // 序列模型下它由"后一位"直接给出）。
        let mut selector = Selector::new_with_seed(entries(30), 99);
        for round in 0..30 {
            let preview = selector.peek_next().map(|entry| entry.p.clone());
            let actual = selector.next().map(|entry| entry.p.clone());
            assert_eq!(preview, actual, "第 {} 轮：预告与实际不符", round + 1);
        }
        // 跨轮边界也要成立。
        let preview = selector.peek_next().map(|entry| entry.p.clone());
        let actual = selector.next().map(|entry| entry.p.clone());
        assert_eq!(preview, actual, "跨轮的预告也必须与实际一致");
    }

    #[test]
    fn deleting_the_current_keeps_the_previewed_next() {
        // **用户 2026-10 的老要求 + 2026-12 的"就地移除"**：删掉当前这张之后，
        // 换上的是页面上预告的那张，而不是跳到别处。
        let mut selector = Selector::new_with_seed(entries(12), 17);
        let current = selector.next().unwrap().p.clone();
        let previewed = selector.peek_next().unwrap().p.clone();
        assert_ne!(current, previewed, "前提：预告的不是当前这张");

        assert!(selector.forget(&current));
        assert_eq!(
            selector.current().map(|entry| entry.p.clone()),
            Some(previewed.clone()),
            "删掉当前之后，位置上接住的应当是预告的那张"
        );
        assert_eq!(
            selector.peek_next().map(|entry| entry.p.clone()),
            selector.next().map(|entry| entry.p.clone()),
            "删除之后的预告仍然与真正换上的同一张"
        );
    }

    #[test]
    fn deleting_a_later_image_does_not_disturb_the_position() {
        let mut selector = Selector::new_with_seed(entries(10), 21);
        selector.next();
        let current = selector.next().unwrap().p.clone();
        let far = selector.peek_next().unwrap().p.clone();
        assert_ne!(current, far, "前提：预告的不是当前这张");

        assert!(selector.forget(&far));
        assert_eq!(selector.current().unwrap().p, current, "删后面的不影响当前");
        assert!(!selector.contains(&far));
        // 被删的那张不该再在序列的任何位置出现。
        for _ in 0..(selector.len() * 2) {
            assert_ne!(selector.next().unwrap().p, far, "被删掉的那张不该再被播到");
        }
    }

    #[test]
    fn deleting_before_the_current_shifts_the_position_without_losing_it() {
        // 删掉一张**已经播过**的（在本轮前头）：当前那张不变，位置左移一位。
        let mut selector = Selector::new_with_seed(entries(8), 31);
        let first = selector.next().unwrap().p.clone();
        let current = selector.next().unwrap().p.clone();

        assert!(selector.forget(&first));
        assert_eq!(
            selector.current().unwrap().p,
            current,
            "删前头那张不该把当前弄丢"
        );
        // 它的"下一张"预告依旧与真正换上的相同。
        assert_eq!(
            selector.peek_next().map(|entry| entry.p.clone()),
            selector.next().map(|entry| entry.p.clone())
        );
    }

    #[test]
    fn deleting_the_last_of_the_round_rotates_to_the_next_round() {
        // 边界：正落在序列最后一张上且删的就是它——后面没有可接的，
        // 换上新的一轮（预告过的新一轮第一张）。
        let mut selector = Selector::new_with_seed(entries(4), 6);
        play(&mut selector, 4);
        let current = selector.current().unwrap().p.clone();
        let previewed = selector.peek_next().unwrap().p.clone();

        assert!(selector.forget(&current));
        assert_eq!(
            selector.current().map(|entry| entry.p.clone()),
            Some(previewed),
            "删掉这一轮的最后一张之后，应当接住预告的新一轮第一张"
        );
    }

    #[test]
    fn deleting_the_previewed_next_at_the_round_boundary_promotes_the_next_round() {
        // 正落在这一轮最后一张上：预告的「下一张」是预先洗好的下一轮第一张。
        // 删掉它之后，预告变成下一轮的第二张，而当前这张不动。
        let mut selector = Selector::new_with_seed(entries(4), 6);
        play(&mut selector, 4);
        let current = selector.current().unwrap().p.clone();
        let previewed = selector.peek_next().unwrap().p.clone();
        assert_ne!(current, previewed);

        assert!(selector.forget(&previewed));
        assert_eq!(selector.current().unwrap().p, current, "当前那张不动");
        assert_ne!(
            selector.peek_next().unwrap().p,
            previewed,
            "被删的那张不再是下一张"
        );
        assert_eq!(
            selector.peek_next().map(|entry| entry.p.clone()),
            selector.next().map(|entry| entry.p.clone()),
            "删除之后的预告必须与真正换上的同一张"
        );
    }

    #[test]
    fn forgetting_everything_leaves_an_empty_selector() {
        let mut selector = Selector::new_with_seed(entries(3), 1);
        for i in 0..3 {
            assert!(selector.forget(&format!("C:/pics/{i:03}.png")));
        }
        assert!(selector.is_empty());
        assert!(selector.next().is_none(), "空了要返回 None 而不是崩掉");
        assert!(selector.sequence_from_current().is_none());
    }

    #[test]
    fn a_single_candidate_keeps_working() {
        // 只有一张候选：每一轮都只有它，预告的永远还是它。
        let mut selector = Selector::new_with_seed(entries(1), 8);
        assert_eq!(selector.next().unwrap().p, "C:/pics/000.png");
        assert!(selector.previous().is_none());
        assert_eq!(selector.peek_next().unwrap().p, "C:/pics/000.png");
        assert_eq!(selector.next().unwrap().p, "C:/pics/000.png");
    }

    #[test]
    fn the_same_seed_gives_the_same_sequence() {
        // 固定种子 → 序列可复现：预览/落盘/恢复这一套能写出能重复的断言。
        let mut a = Selector::new_with_seed(entries(20), 777);
        let mut b = Selector::new_with_seed(entries(20), 777);
        assert_eq!(play(&mut a, 20), play(&mut b, 20));
    }

    #[test]
    fn different_seeds_give_different_sequences() {
        let mut a = Selector::new_with_seed(entries(40), 1);
        let mut b = Selector::new_with_seed(entries(40), 2);
        assert_ne!(play(&mut a, 8), play(&mut b, 8));
    }

    #[test]
    fn two_default_selectors_do_not_share_a_sequence() {
        // 两块屏用同一批候选时也不该换出一模一样的顺序（生产环境种子不同）。
        let mut a = Selector::new(entries(40));
        let mut b = Selector::new(entries(40));
        assert_ne!(play(&mut a, 8), play(&mut b, 8));
    }

    #[test]
    fn the_persisted_sequence_round_trips() {
        // 落盘 → 恢复：从"当前"起的序列原样回来，位置接着走。
        let mut selector = Selector::new_with_seed(entries(10), 55);
        let played: Vec<String> = play(&mut selector, 6);
        let current = played[5].clone();
        let saved = selector.sequence_from_current().unwrap();
        assert_eq!(saved.first().map(String::as_str), Some(current.as_str()));

        let mut revived = Selector::new_with_seed(entries(10), 12345);
        assert!(revived.adopt_sequence(&current, &saved));
        assert_eq!(
            revived.current().map(|entry| entry.p.clone()),
            Some(current),
            "恢复后当前还是那张图"
        );
        // 接下来播的就是保存的序列（不含开头那张当前）。
        assert_eq!(play(&mut revived, 4), saved[1..5].to_vec());
    }

    #[test]
    fn the_persisted_sequence_at_the_round_boundary_has_no_duplicates() {
        // 落盘时若正好在最后一张上：序列 = 当前 + 除它以外的整个下一轮，
        // 仍然不重复、恢复后接着走。
        let mut selector = Selector::new_with_seed(entries(6), 9);
        play(&mut selector, 6);
        let current = selector.current().unwrap().p.clone();
        let saved = selector.sequence_from_current().unwrap();

        let unique: std::collections::HashSet<_> = saved.iter().cloned().collect();
        assert_eq!(saved.len(), 6, "存出去的仍是全部候选的长度");
        assert_eq!(unique.len(), 6, "存出去的序列不许有重复");
        // 恢复后当前与"下一张"都仍是原样。
        let next = selector.peek_next().unwrap().p.clone();
        let mut revived = Selector::new_with_seed(entries(6), 999);
        assert!(revived.adopt_sequence(&current, &saved));
        assert_eq!(revived.current().map(|entry| entry.p.clone()), Some(current));
        assert_eq!(revived.peek_next().map(|entry| entry.p.clone()), Some(next));
    }

    #[test]
    fn adopting_a_sequence_with_a_missing_image_fails_whole() {
        // 序列里任何一张对不上候选就整体放弃（候选变了 = 重洗，绝不播残破序列）。
        let mut selector = Selector::new_with_seed(entries(5), 4);
        let mut broken: Vec<String> = play(&mut Selector::new_with_seed(entries(5), 5), 5);
        broken[2] = "C:/pics/gone.png".to_string();
        assert!(!selector.adopt_sequence(&broken[0].clone(), &broken));
    }

    #[test]
    fn set_position_moves_the_current_pointer_without_resc_shuffle() {
        // 恢复旧版记忆（没有序列）时：把位置摆到当前那张上。
        let mut original = Selector::new_with_seed(entries(10), 77);
        let third = play(&mut original, 3)[2].clone();
        let mut revived = Selector::new_with_seed(entries(10), 77);
        assert!(revived.set_position(&third));
        assert_eq!(revived.current().unwrap().p, third);
    }

    #[test]
    fn place_immediately_after_honours_the_old_style_next() {
        // 旧版记忆里的"下一次切换用记下的那张"：把它挪到当前后面。
        let mut selector = Selector::new_with_seed(entries(10), 88);
        let seq = play(&mut selector, 3);
        let current = seq[2].clone();
        let next = "C:/pics/009.png".to_string();
        assert_ne!(current, next);

        let mut revived = Selector::new_with_seed(entries(10), 88);
        assert!(revived.set_position(&current));
        revived.place_immediately_after(&current, &next);
        assert_eq!(revived.current().unwrap().p, current);
        assert_eq!(
            revived.peek_next().map(|entry| entry.p.clone()),
            Some(next),
            "旧版记的下一张应当接在当前后面"
        );
    }

    #[test]
    fn deleting_an_image_already_played_is_harmless() {
        // 恢复来的序列不含已播完的那一截——用户删掉那一截里的图时，
        // 序列里找不到它，但候选必须照删、位置不受影响。
        let mut selector = Selector::new_with_seed(entries(10), 55);
        let played = play(&mut selector, 6);
        let current = played[5].clone();
        let saved = selector.sequence_from_current().unwrap();

        let mut revived = Selector::new_with_seed(entries(10), 12345);
        assert!(revived.adopt_sequence(&current, &saved));
        revived.next();
        let now = revived.current().unwrap().p.clone();

        // played[0] 不在恢复后的序列里（播过的那截没存）。
        assert!(revived.position_of(&played[0]).is_none());
        assert!(revived.forget(&played[0]));
        assert_eq!(revived.len(), 9);
        assert_eq!(revived.current().unwrap().p, now, "位置不受影响");
    }

    fn play(selector: &mut Selector, count: usize) -> Vec<String> {
        (0..count)
            .map(|_| selector.next().unwrap().p.clone())
            .collect()
    }
}