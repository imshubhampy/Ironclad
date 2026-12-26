use crate::chess::{is_capture, is_castling, is_en_passant};
use cozy_chess::{Board, Move, Piece};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const INF: i32 = 32_000;
const MATE: i32 = 30_000;
const MAX_PLY: usize = 128;
const VALUES: [i32; 6] = [100, 320, 335, 500, 950, 0];
const HISTORY_LIMIT: i32 = 20_000;
/// Number of independently locked hash-table shards.
const TT_SHARDS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bound {
    Exact,
    Lower,
    Upper,
}
#[derive(Clone, Copy)]
struct Entry {
    key: u64,
    best: Option<Move>,
    score: i32,
    depth: i16,
    bound: Bound,
}

struct Shard {
    entries: Mutex<Vec<Option<Entry>>>,
}

/// Transposition table reused between searches.
///
/// Sharded with `try_lock`: under contention a probe or store simply fails
/// (a miss or a skipped write) instead of blocking the search.
pub struct Tt {
    shards: Vec<Shard>,
    per_shard: usize,
}
impl Tt {
    pub fn new(hash_mb: usize) -> Self {
        let count =
            (hash_mb.max(1) * 1024 * 1024 / std::mem::size_of::<Option<Entry>>()).max(TT_SHARDS);
        let per_shard = (count / TT_SHARDS).max(1);
        Self {
            shards: (0..TT_SHARDS)
                .map(|_| Shard {
                    entries: Mutex::new(vec![None; per_shard]),
                })
                .collect(),
            per_shard,
        }
    }
    fn locate(&self, key: u64) -> (usize, usize) {
        let n = self.shards.len();
        let shard = key as usize % n;
        let idx = ((key / n as u64) as usize) % self.per_shard;
        (shard, idx)
    }
    fn probe(&self, key: u64) -> Option<Entry> {
        let (s, i) = self.locate(key);
        let entries = self.shards[s].entries.try_lock().ok()?;
        let entry = entries[i];
        drop(entries);
        entry.filter(|e| e.key == key)
    }
    fn store(&self, entry: Entry) {
        let (s, i) = self.locate(entry.key);
        let Ok(mut entries) = self.shards[s].entries.try_lock() else {
            return;
        };
        let replace = entries[i].is_none_or(|e| e.key == entry.key || entry.depth >= e.depth);
        if replace {
            entries[i] = Some(entry);
        }
    }
    /// Occupancy in permille, sampled from the first entries of each shard.
    fn hashfull(&self) -> usize {
        let mut used = 0;
        let mut sampled = 0;
        for shard in &self.shards {
            let Ok(entries) = shard.entries.try_lock() else {
                continue;
            };
            for entry in entries.iter().take(64) {
                if entry.is_some() {
                    used += 1;
                }
                sampled += 1;
                if sampled >= 1000 {
                    break;
                }
            }
            if sampled >= 1000 {
                break;
            }
        }
        used * 1000 / sampled.max(1)
    }
}

/// Square-pair index (0..4096) for counter-move heuristics.
fn move_index(mv: Move) -> usize {
    mv.from as usize * 64 + mv.to as usize
}

/// State shared by every thread of one search: node budget, the best root
/// move found so far, and the output flag. Heuristics stay thread-local.
#[derive(Clone)]
pub struct SharedState {
    pub nodes: Arc<AtomicU64>,
    /// (move, score, depth) of the deepest fully searched iteration.
    pub best: Arc<Mutex<(Option<Move>, i32, u8)>>,
}

impl SharedState {
    pub fn new() -> Self {
        Self {
            nodes: Arc::new(AtomicU64::new(0)),
            best: Arc::new(Mutex::new((None, 0, 0))),
        }
    }
    fn publish(&self, mv: Option<Move>, score: i32, depth: u8) {
        if let Ok(mut slot) = self.best.lock() {
            if depth > slot.2 {
                *slot = (mv, score, depth);
            }
        }
    }
    fn best_move(&self) -> Option<Move> {
        self.best.lock().ok().and_then(|slot| slot.0)
    }
}

/// Shared state passed to the asynchronous search.
#[derive(Clone)]
pub struct SearchParams {
    pub tt: Arc<Tt>,
    pub stop: Arc<AtomicBool>,
    pub deadline: Arc<Mutex<Option<Instant>>>,
    /// Hashes of the positions before the root, for repetition detection.
    pub root_history: Vec<u64>,
    /// Hard node budget for the search; `u64::MAX` means unlimited.
    pub max_nodes: u64,
    pub shared: SharedState,
    /// Helper threads search silently; only the main thread emits UCI output.
    pub silent: bool,
}

pub struct Searcher {
    tt: Arc<Tt>,
    nodes: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    deadline: Arc<Mutex<Option<Instant>>>,
    max_nodes: u64,
    shared: SharedState,
    silent: bool,
    started: Instant,
    killers: [[Option<Move>; 2]; MAX_PLY],
    history: [[[i32; 64]; 64]; 2],
    counters: [[Option<Move>; 4096]; 2],
    /// Static evaluation from the same side two plies ago, for the
    /// "improving" heuristic used by pruning and reductions.
    static_eval: [i32; MAX_PLY],

    root_best: Option<Move>,
    seldepth: usize,
    root_history: Vec<u64>,
    /// Ancestor hashes of the current search path (repetition detection).
    hash_path: [u64; MAX_PLY + 2],
}

impl Searcher {
    pub fn new(p: SearchParams) -> Self {
        Self {
            tt: p.tt,
            nodes: p.shared.nodes.clone(),
            stop: p.stop,
            deadline: p.deadline,
            max_nodes: p.max_nodes,
            shared: p.shared,
            silent: p.silent,
            started: Instant::now(),
            killers: [[None; 2]; MAX_PLY],
            history: [[[0; 64]; 64]; 2],
            counters: [[None; 4096]; 2],
            static_eval: [0; MAX_PLY],
            root_best: None,
            seldepth: 0,
            root_history: p.root_history,
            hash_path: [0; MAX_PLY + 2],
        }
    }
    fn stopped(&self) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return true;
        }
        self.deadline
            .lock()
            .map(|d| d.is_some_and(|t| Instant::now() >= t))
            .unwrap_or(false)
    }
    fn poll(&mut self) -> bool {
        let nodes = self.nodes.load(Ordering::Relaxed);
<<<<<<< HEAD
        if nodes >= self.max_nodes {
=======
        if nodes > self.max_nodes {
>>>>>>> origin/master
            self.stop.store(true, Ordering::Relaxed);
        }
        if nodes & 2047 == 0 && self.stopped() {
            self.stop.store(true, Ordering::Relaxed);
        }
        self.stop.load(Ordering::Relaxed)
    }
    /// 50-move rule and repetition within the irreversible-move window.
    fn is_draw(&self, board: &Board, key: u64, ply: usize, fictional: bool) -> bool {
        if ply == 0 || fictional {
            return false;
        }
        if board.halfmove_clock() >= 100 {
            return true;
        }
        let clock = board.halfmove_clock() as usize;
        if clock < 2 {
            return false;
        }
        let window = clock.min(ply);
        for &h in &self.hash_path[ply - window..ply] {
            if h == key {
                return true;
            }
        }
        let before_root = clock.saturating_sub(ply);
        for &h in self.root_history.iter().rev().take(before_root) {
            if h == key {
                return true;
            }
        }
        false
    }
    fn draw_score(&self, board: &Board, key: u64, ply: usize, fictional: bool) -> Option<i32> {
        if self.is_draw(board, key, ply, fictional) {
            // Checkmate takes precedence over the fifty-move and repetition draws.
            return Some(
                if !board.checkers().is_empty() && !board.generate_moves(|_| true) {
                    -MATE + ply as i32
                } else {
                    0
                },
            );
        }
        // Insufficient material is a dead draw regardless of the clock. The
        // cheap piece-count gate keeps this off the hot path in normal games.
        if ply > 0 && board.occupied().len() <= 4 && Self::insufficient_material(board) {
            return Some(0);
        }
        None
    }
    fn generate(board: &Board) -> Vec<Move> {
        let mut out = Vec::with_capacity(64);
        board.generate_moves(|group| {
            out.extend(group);
            false
        });
        out
    }
    /// Captures and promotions only, for quiescence outside of check.
    fn generate_captures(board: &Board) -> Vec<Move> {
        let mut out = Vec::with_capacity(16);
        board.generate_moves(|group| {
            for mv in group {
                if crate::chess::is_capture(board, mv) || mv.promotion.is_some() {
                    out.push(mv);
                }
            }
            false
        });
        out
    }
    fn has_non_pawn_material(board: &Board) -> bool {
        let own = board.colors(board.side_to_move());
        let majors = board.pieces(Piece::Rook) | board.pieces(Piece::Queen);
        if !(majors & own).is_empty() {
            return true;
        }
        let minors = (board.pieces(Piece::Knight) | board.pieces(Piece::Bishop)) & own;
        minors.len() >= 2
    }
    /// Positions no sequence of legal moves can mate from: bare kings, a lone
    /// minor, or a single bishop each on the same colour complex.
    fn insufficient_material(board: &Board) -> bool {
        if !board.pieces(Piece::Pawn).is_empty()
            || !board.pieces(Piece::Rook).is_empty()
            || !board.pieces(Piece::Queen).is_empty()
        {
            return false;
        }
        let bishops = board.pieces(Piece::Bishop);
        let knights = board.pieces(Piece::Knight);
        if bishops.len() + knights.len() <= 1 {
            return true;
        }
        if knights.is_empty() && bishops.len() == 2 {
            // One bishop per side: a draw only when both sit on the same
            // coloured complex.
            let mut square_color = [None; 2];
            for square in bishops {
                if let Some(color) = board.color_on(square) {
                    square_color[usize::from(color == cozy_chess::Color::White)] =
                        Some((square.file() as usize + square.rank() as usize) % 2);
                }
            }
            if let (Some(white), Some(black)) = (square_color[0], square_color[1]) {
                return white == black;
            }
        }
        false
    }
    fn capture_value(board: &Board, mv: Move) -> i32 {
        let victim = if is_en_passant(board, mv) {
            VALUES[Piece::Pawn as usize]
        } else {
            board.piece_on(mv.to).map_or(0, |p| VALUES[p as usize])
        };
        let attacker = board.piece_on(mv.from).map_or(0, |p| VALUES[p as usize]);
        victim * 16 - attacker
    }
    /// Material gain from a capture sequence, assuming each side uses its
    /// least valuable legal recapture. Legal move generation handles pins,
    /// king captures, and x-rays as pieces leave the target square.
    fn static_exchange(board: &Board, mv: Move) -> i32 {
        if !is_capture(board, mv) {
            return mv.promotion.map_or(0, |piece| {
                VALUES[piece as usize] - VALUES[Piece::Pawn as usize]
            });
        }

        let victim = if is_en_passant(board, mv) {
            VALUES[Piece::Pawn as usize]
        } else {
            board
                .piece_on(mv.to)
                .map_or(0, |piece| VALUES[piece as usize])
        };
        let mut gains = [0; 32];
        gains[0] = victim
            + mv.promotion.map_or(0, |piece| {
                VALUES[piece as usize] - VALUES[Piece::Pawn as usize]
            });

        let mut position = board.clone();
        let mut occupant = mv
            .promotion
            .or_else(|| board.piece_on(mv.from))
            .unwrap_or(Piece::Pawn);
        position.play_unchecked(mv);
        let mut depth = 0;

        while depth + 1 < gains.len() {
            let Some(reply) = Self::least_attacker(&position, mv.to) else {
                break;
            };

            depth += 1;
            gains[depth] = VALUES[occupant as usize] - gains[depth - 1];
            let attacker = position.piece_on(reply.from).unwrap_or(Piece::Pawn);
            if let Some(promotion) = reply.promotion {
                gains[depth] += VALUES[promotion as usize] - VALUES[Piece::Pawn as usize];
                occupant = promotion;
            } else {
                occupant = attacker;
            }
            position.play_unchecked(reply);
        }

        while depth > 0 {
            gains[depth - 1] = -(-gains[depth - 1]).max(gains[depth]);
            depth -= 1;
        }
        gains[0]
    }
    fn least_attacker(board: &Board, target: cozy_chess::Square) -> Option<Move> {
        for piece in [
            Piece::Pawn,
            Piece::Knight,
            Piece::Bishop,
            Piece::Rook,
            Piece::Queen,
            Piece::King,
        ] {
            for from in board.colors(board.side_to_move()) {
                if board.piece_on(from) != Some(piece)
                    || !attacks_square(board, from, target, piece, board.side_to_move())
                {
                    continue;
                }
                let promotion = (piece == Piece::Pawn
                    && target.relative_to(board.side_to_move()).rank() as usize == 7)
                    .then_some(Piece::Queen);
                let mv = Move {
                    from,
                    to: target,
                    promotion,
                };
                if board.is_legal(mv) {
                    return Some(mv);
                }
            }
        }
        None
    }
    fn update_history(&mut self, side: usize, mv: Move, bonus: i32) {
        let bonus = bonus.clamp(-HISTORY_LIMIT, HISTORY_LIMIT);
        let value = &mut self.history[side][mv.from as usize][mv.to as usize];
        *value += bonus - *value * bonus.abs() / HISTORY_LIMIT;
        *value = (*value).clamp(-HISTORY_LIMIT, HISTORY_LIMIT);
    }
<<<<<<< HEAD
    fn order(
        &self,
        board: &Board,
        moves: &mut [Move],
        hash: Option<Move>,
        previous: Option<Move>,
        ply: usize,
    ) {
        let side = board.side_to_move() as usize;
        let counter = previous.and_then(|mv| self.counters[side][move_index(mv)]);
=======
    fn order(&self, board: &Board, moves: &mut [Move], hash: Option<Move>, ply: usize) {
        let side = board.side_to_move() as usize;
>>>>>>> origin/master
        moves.sort_unstable_by_key(|&m| {
            if Some(m) == hash {
                return 2_000_000;
            }
            if is_capture(board, m) {
                let see = Self::static_exchange(board, m);
                let good_capture_bonus = if see >= 0 { 1_000_000 } else { 100_000 };
                return good_capture_bonus + see * 12 + Self::capture_value(board, m);
            }
            if let Some(promotion) = m.promotion {
                return 900_000 + Self::static_exchange(board, m) + VALUES[promotion as usize];
            }
            // Castling is quiet but worth finding early.
            if is_castling(board, m) {
                return 830_000;
            }
<<<<<<< HEAD
=======
            if ply < MAX_PLY && self.counters[side][move_index(m)] == Some(m) {
                return 720_000;
            }
>>>>>>> origin/master
            if ply < MAX_PLY && self.killers[ply][0] == Some(m) {
                return 800_000;
            }
            if ply < MAX_PLY && self.killers[ply][1] == Some(m) {
                return 790_000;
            }
<<<<<<< HEAD
            if counter == Some(m) {
                return 780_000;
            }
=======
>>>>>>> origin/master
            self.history[side][m.from as usize][m.to as usize]
        });
        moves.reverse();
    }
    fn store(
        &self,
        key: u64,
        best: Option<Move>,
        score: i32,
        depth: i32,
        bound: Bound,
        ply: usize,
    ) {
        let score = if score > MATE - 1000 {
            score + ply as i32
        } else if score < -MATE + 1000 {
            score - ply as i32
        } else {
            score
        };
        self.tt.store(Entry {
            key,
            best,
            score,
            depth: depth as i16,
            bound,
        });
    }
    fn tt_score(score: i32, ply: usize) -> i32 {
        if score > MATE - 1000 {
            score - ply as i32
        } else if score < -MATE + 1000 {
            score + ply as i32
        } else {
            score
        }
    }
    fn quiescence(
        &mut self,
        board: &Board,
        mut alpha: i32,
        beta: i32,
        ply: usize,
        fictional: bool,
<<<<<<< HEAD
        previous: Option<Move>,
=======
>>>>>>> origin/master
    ) -> i32 {
        self.nodes.fetch_add(1, Ordering::Relaxed);
        self.seldepth = self.seldepth.max(ply);
        if self.poll() {
            return crate::eval::evaluate(board);
        }
        if ply >= MAX_PLY - 1 {
            return crate::eval::evaluate(board);
        }
        let key = board.hash();
        if let Some(score) = self.draw_score(board, key, ply, fictional) {
            return score;
        }
        if !fictional {
            self.hash_path[ply] = key;
        }
<<<<<<< HEAD
        // A mate cannot be delivered in fewer than `ply` moves. Tightening
        // the window here also avoids spending nodes proving impossible mate
        // distances once a forced mate score is already in the window.
        alpha = alpha.max(-MATE + ply as i32);
        let beta = beta.min(MATE - ply as i32 - 1);
        if alpha >= beta {
            return alpha;
        }
=======
>>>>>>> origin/master
        let in_check = !board.checkers().is_empty();
        let stand = crate::eval::evaluate(board);
        if !in_check {
            if stand >= beta {
                // Stand-pat is invalid in stalemate. Check for a legal move
                // before accepting the cutoff; the ordinary move loop below
                // handles stalemates when stand-pat does not cut off.
                return if board.generate_moves(|_| true) {
                    beta
                } else {
                    0
                };
            }
            alpha = alpha.max(stand);
        }
        let mut moves = if in_check {
            Self::generate(board)
        } else {
            Self::generate_captures(board)
        };
        if moves.is_empty() {
            return if in_check {
                -MATE + ply as i32
            } else if board.generate_moves(|_| true) {
                alpha
            } else {
                0
            };
        }
        let tt_move = self.tt.probe(key).and_then(|e| e.best);
<<<<<<< HEAD
        self.order(board, &mut moves, tt_move, previous, ply);
=======
        self.order(board, &mut moves, tt_move, ply);
>>>>>>> origin/master
        for mv in moves {
            let mut child = board.clone();
            child.play_unchecked(mv);
            // Delta pruning: skip quiet captures that can't realistically
            // bring us above alpha — the SEE value already includes any
            // recapture margin.
            if !in_check
                && mv.promotion.is_none()
                && child.checkers().is_empty()
                && stand + Self::static_exchange(board, mv) < alpha
            {
                continue;
            }
<<<<<<< HEAD
            let score = -self.quiescence(&child, -beta, -alpha, ply + 1, fictional, Some(mv));
=======
            let score = -self.quiescence(&child, -beta, -alpha, ply + 1, fictional);
>>>>>>> origin/master
            if self.stop.load(Ordering::Relaxed) {
                return alpha;
            }
            if score >= beta {
                return beta;
            }
            alpha = alpha.max(score);
        }
        alpha
    }
    #[allow(clippy::too_many_arguments)]
    fn search(
        &mut self,
        board: &Board,
        depth: i32,
        mut alpha: i32,
        beta: i32,
        ply: usize,
        pv: bool,
        fictional: bool,
        excluded: Option<Move>,
<<<<<<< HEAD
        previous: Option<Move>,
    ) -> i32 {
        if depth <= 0 {
            return self.quiescence(board, alpha, beta, ply, fictional, previous);
=======
    ) -> i32 {
        if depth <= 0 {
            return self.quiescence(board, alpha, beta, ply, fictional);
>>>>>>> origin/master
        }
        self.nodes.fetch_add(1, Ordering::Relaxed);
        self.seldepth = self.seldepth.max(ply);
        if self.poll() {
            return crate::eval::evaluate(board);
        }
        if ply >= MAX_PLY - 1 {
            return crate::eval::evaluate(board);
        }
        let key = board.hash();

        if let Some(score) = self.draw_score(board, key, ply, fictional) {
            return score;
        }
        if !fictional {
            self.hash_path[ply] = key;
        }

<<<<<<< HEAD
        // Mate-distance pruning: any mate score at this ply is bounded by
        // the number of moves still available before the terminal position.
        alpha = alpha.max(-MATE + ply as i32);
        let beta = beta.min(MATE - ply as i32 - 1);
        if alpha >= beta {
            return alpha;
        }

=======
>>>>>>> origin/master
        let original_alpha = alpha;
        let hit = self.tt.probe(key);
        if excluded.is_none() {
            if let Some(e) = hit {
                if !pv && e.depth as i32 >= depth {
                    let score = Self::tt_score(e.score, ply);
                    match e.bound {
                        Bound::Exact => return score,
                        Bound::Lower if score >= beta => return score,
                        Bound::Upper if score <= alpha => return score,
                        _ => {}
                    }
                }
            }
        }
        let in_check = !board.checkers().is_empty();
        let static_eval = if in_check {
            -INF
        } else {
            crate::eval::evaluate(board)
        };
        self.static_eval[ply] = static_eval;
        let improving = ply >= 2 && static_eval > self.static_eval[ply - 2];

        // Null-move pruning: pass when the position is quiet and we have
        // non-pawn material (zugzwang-prone endgames are excluded). Deeper
        // cutoffs are verified by a normal re-search.
        if excluded.is_none()
            && ply > 0
            && depth >= 3
            && !in_check
            && beta > -MATE + 1000
            && beta < MATE - 1000
            && Self::has_non_pawn_material(board)
        {
            if let Some(null) = board.null_move() {
                let reduction = 2 + depth / 6;
                let score = -self.search(
                    &null,
                    (depth - 1 - reduction).max(0),
                    -beta,
                    -beta + 1,
                    ply + 1,
                    false,
                    true,
                    None,
<<<<<<< HEAD
                    None,
=======
>>>>>>> origin/master
                );
                if self.stop.load(Ordering::Relaxed) {
                    return alpha;
                }
                if score >= beta {
                    if depth < 7 {
                        return if board.generate_moves(|_| true) {
                            beta
                        } else {
                            0
                        };
                    }
<<<<<<< HEAD
                    let verify = self.search(
                        board,
                        depth - 1,
                        beta - 1,
                        beta,
                        ply,
                        pv,
                        fictional,
                        None,
                        previous,
                    );
=======
                    let verify =
                        self.search(board, depth - 1, beta - 1, beta, ply, pv, fictional, None);
>>>>>>> origin/master
                    if verify >= beta {
                        return verify;
                    }
                }
            }
        }

        // Reverse futility (static null move) and razoring on quiet,
        // non-PV nodes. Pruning is disabled at the root so every root search
        // still produces a move.
        if excluded.is_none() && ply > 0 && !in_check && !pv && depth <= 6 {
            let margin = 80 + 100 * depth + if improving { 0 } else { 30 };
            if beta < MATE - 1000 && static_eval - margin >= beta {
                return if board.generate_moves(|_| true) {
                    beta
                } else {
                    0
                };
            }
            if depth <= 2 && static_eval + 300 * depth < alpha {
<<<<<<< HEAD
                return self.quiescence(board, alpha, beta, ply, fictional, previous);
=======
                return self.quiescence(board, alpha, beta, ply, fictional);
>>>>>>> origin/master
            }
        }

        let mut moves = Self::generate(board);
        if moves.is_empty() {
            return if in_check { -MATE + ply as i32 } else { 0 };
        }
<<<<<<< HEAD
        self.order(board, &mut moves, hit.and_then(|e| e.best), previous, ply);
=======
        self.order(board, &mut moves, hit.and_then(|e| e.best), ply);
>>>>>>> origin/master
        let mut best_score = -INF;
        let mut best_move = None;
        let mut legal = 0;
        let history_side = board.side_to_move() as usize;
        for (i, mv) in moves.iter().copied().enumerate() {
            if excluded == Some(mv) {
                continue;
            }
            let capture = is_capture(board, mv);
            let pawn_move = board.piece_on(mv.from) == Some(Piece::Pawn);
            let castling = is_castling(board, mv);
            let mut child = board.clone();
            child.play_unchecked(mv);
            let gives_check = !child.checkers().is_empty();
            let quiet = !capture && mv.promotion.is_none();
            // Futility and late-move pruning on quiet, non-check moves. The
            // first legal move is always searched so the score stays sound.
            if quiet
                && !gives_check
                && !in_check
                && !pv
                && ply > 0
                && depth <= 3
                && legal > 0
                && ((!improving && static_eval + 200 * depth <= alpha)
                    || (legal > 4 + depth * 4
                        && self.history[history_side][mv.from as usize][mv.to as usize] < 0))
            {
                continue;
            }
            legal += 1;
            let mut next_depth = depth - 1;
            if gives_check && depth >= 2 && ply < 8 {
                next_depth += 1;
            }
            let score = if i == 0 {
                // Singular extension: if no alternative reaches alpha on its
                // own, the PV move is singular and deserves an extra depth.
                let singular_entry = hit.filter(|entry| {
                    entry.best == Some(mv)
                        && entry.depth as i32 >= depth - 2
                        && matches!(entry.bound, Bound::Exact | Bound::Lower)
                });
                if pv && ply > 0 && depth >= 8 && !capture && !gives_check && excluded.is_none() {
                    if let Some(entry) = singular_entry {
                        let tt_score = Self::tt_score(entry.score, ply);
                        let probe = self.search(
                            board,
                            depth - 1,
                            tt_score - 2 * depth,
                            tt_score - 2 * depth + 1,
                            ply,
                            false,
                            fictional,
                            Some(mv),
<<<<<<< HEAD
                            previous,
=======
>>>>>>> origin/master
                        );
                        if probe < tt_score - 2 * depth {
                            next_depth += 1;
                        }
                    }
                }
                -self.search(
                    &child,
                    next_depth,
                    -beta,
                    -alpha,
                    ply + 1,
                    pv,
                    fictional,
                    None,
<<<<<<< HEAD
                    Some(mv),
=======
>>>>>>> origin/master
                )
            } else {
                // Lower the reduction on moves whose history is promising.
                let mut red = 0i32;
                if depth >= 3 {
                    if i >= 4 && !capture && !pawn_move && !castling && !in_check && !gives_check {
                        // Deeper reductions for late moves at higher depth: the
                        // reduced search is re-searched in full if it beats
                        // alpha, so this is fail-safe.
                        red = 1
                            + (i >= 8) as i32
                            + (i >= 16 && depth >= 6) as i32
                            + (i >= 24 && depth >= 10) as i32;
                        if improving {
                            red = red.saturating_sub(1);
                        }
                        let hist = self.history[history_side][mv.from as usize][mv.to as usize];
                        if hist > HISTORY_LIMIT / 2 {
                            red = red.saturating_sub(1);
                        } else if hist < -HISTORY_LIMIT / 4 {
                            red += 1;
                        }
                        red = red.min((depth - 1).max(0));
                    } else if is_capture(board, mv) && Self::static_exchange(board, mv) < 0 {
                        red = 1;
                    }
                }
                let mut s = -self.search(
                    &child,
                    (next_depth - red).max(0),
                    -alpha - 1,
                    -alpha,
                    ply + 1,
                    false,
                    fictional,
                    None,
<<<<<<< HEAD
                    Some(mv),
=======
>>>>>>> origin/master
                );
                if s > alpha && red > 0 {
                    s = -self.search(
                        &child,
                        next_depth,
                        -alpha - 1,
                        -alpha,
                        ply + 1,
                        false,
                        fictional,
                        None,
<<<<<<< HEAD
                        Some(mv),
=======
>>>>>>> origin/master
                    );
                }
                if s > alpha && s < beta {
                    s = -self.search(
                        &child,
                        next_depth,
                        -beta,
                        -alpha,
                        ply + 1,
                        pv,
                        fictional,
                        None,
<<<<<<< HEAD
                        Some(mv),
=======
>>>>>>> origin/master
                    );
                }
                s
            };
            if self.stop.load(Ordering::Relaxed) {
                return alpha;
            }
            if score > best_score {
                best_score = score;
                best_move = Some(mv);
            }
            if score > alpha {
                alpha = score;
                if ply == 0 && excluded.is_none() {
                    self.root_best = Some(mv);
                }
            }
            if alpha >= beta {
                if !capture && ply < MAX_PLY {
<<<<<<< HEAD
                    if let Some(previous) = previous {
                        self.counters[history_side][move_index(previous)] = Some(mv);
                    }
=======
                    self.counters[history_side][move_index(mv)] = Some(mv);
>>>>>>> origin/master
                    if self.killers[ply][0] != Some(mv) {
                        self.killers[ply][1] = self.killers[ply][0];
                        self.killers[ply][0] = Some(mv);
                    }
                    let bonus = (depth * depth * 16).min(HISTORY_LIMIT);
                    self.update_history(history_side, mv, bonus);
                    for &failed in &moves[..i] {
                        if !is_capture(board, failed) {
                            self.update_history(history_side, failed, -bonus / 2);
                        }
                    }
                }
                break;
            }
        }
        if legal == 0 {
            return if in_check { -MATE + ply as i32 } else { 0 };
        }
        let bound = if best_score <= original_alpha {
            Bound::Upper
        } else if best_score >= beta {
            Bound::Lower
        } else {
            Bound::Exact
        };
        // Singular probes search with an excluded move; their scores and
        // bounds are not valid TT entries for the real position.
        if excluded.is_none() && !self.stop.load(Ordering::Relaxed) {
            self.store(key, best_move, best_score, depth, bound, ply);
        }
        best_score
    }
    pub fn run(&mut self, board: Board, max_depth: usize) {
        let mut best = Self::generate(&board).first().copied();
        let mut prev = 0;
        for depth in 1..=max_depth.min(120) {
            if self.stopped() || self.nodes.load(Ordering::Relaxed) > self.max_nodes {
                break;
            }
            self.seldepth = 0;
            let window = if depth >= 4 { 35 } else { INF };
            let (mut alpha, mut beta) = if window == INF {
                (-INF, INF)
            } else {
                (prev - window, prev + window)
            };
            let mut score;
            loop {
                self.root_best = best;
<<<<<<< HEAD
                score = self.search(
                    &board,
                    depth as i32,
                    alpha,
                    beta,
                    0,
                    true,
                    false,
                    None,
                    None,
                );
=======
                score = self.search(&board, depth as i32, alpha, beta, 0, true, false, None);
>>>>>>> origin/master
                if self.stop.load(Ordering::Relaxed) {
                    break;
                }
                if score <= alpha && alpha > -INF {
                    if !self.silent {
                        eprintln!(
                            "info string aspiration depth {} score {}: lowering window",
                            depth,
                            score_uci(score)
                        );
                    }
                    alpha = -INF;
                    continue;
                }
                if score >= beta && beta < INF {
                    if !self.silent {
                        eprintln!(
                            "info string aspiration depth {} score {}: raising window",
                            depth,
                            score_uci(score)
                        );
                    }
                    beta = INF;
                    continue;
                }
                break;
            }
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            best = self.root_best.or(best);
            prev = score;
            self.shared.publish(best, score, depth as u8);
            if !self.silent {
                let nodes = self.nodes.load(Ordering::Relaxed);
                let elapsed = self.started.elapsed().as_millis().max(1);
                let pv = self.extract_pv(&board, depth);
                println!(
                    "info depth {} seldepth {} score {} nodes {} nps {} hashfull {} time {} pv {}",
                    depth,
                    self.seldepth,
                    score_uci(score),
                    nodes,
                    nodes as u128 * 1000 / elapsed,
                    self.tt.hashfull(),
                    elapsed,
                    crate::chess::format_pv(&board, &pv)
                );
                let _ = io::stdout().flush();
            }
            // A forced mate is proven: no deeper iteration can improve on it.
            if score.abs() > MATE - 1000 {
                self.stop.store(true, Ordering::Relaxed);
                break;
            }
        }
        if self.silent {
            return;
        }
        let best = self.shared.best_move().or(best);
        println!(
            "bestmove {}",
            best.map_or_else(
                || "0000".to_string(),
                |m| crate::chess::format_uci_move(&board, m)
            )
        );
        let _ = io::stdout().flush();
    }
    fn extract_pv(&self, board: &Board, depth: usize) -> Vec<Move> {
        let mut b = board.clone();
        let mut pv = Vec::new();
        let mut seen = Vec::new();
        for _ in 0..depth.min(24) {
            let key = b.hash();
            if seen.contains(&key) {
                break;
            }
            seen.push(key);
            let Some(e) = self.tt.probe(key).filter(|e| e.key == key) else {
                break;
            };
            let Some(mv) = e.best else {
                break;
            };
            if !b.is_legal(mv) {
                break;
            }
            pv.push(mv);
            b.play_unchecked(mv);
        }
        pv
    }
}

fn attacks_square(
    board: &Board,
    from: cozy_chess::Square,
    to: cozy_chess::Square,
    piece: Piece,
    color: cozy_chess::Color,
) -> bool {
    let df = to.file() as i8 - from.file() as i8;
    let dr = to.rank() as i8 - from.rank() as i8;
    let diagonal = df != 0 && df.abs() == dr.abs();
    let straight = (df == 0) != (dr == 0);
    let attacks = match piece {
        Piece::Pawn => {
            dr == if color == cozy_chess::Color::White {
                1
            } else {
                -1
            } && df.abs() == 1
        }
        Piece::Knight => (df.abs() == 1 && dr.abs() == 2) || (df.abs() == 2 && dr.abs() == 1),
        Piece::King => df.abs() <= 1 && dr.abs() <= 1 && (df != 0 || dr != 0),
        Piece::Bishop => diagonal,
        Piece::Rook => straight,
        Piece::Queen => diagonal || straight,
    };
    if !attacks {
        return false;
    }
    if !matches!(piece, Piece::Bishop | Piece::Rook | Piece::Queen) {
        return true;
    }
    let step_file = df.signum();
    let step_rank = dr.signum();
    let mut square = from;
    while let Some(next) = square.try_offset(step_file, step_rank) {
        if next == to {
            return true;
        }
        if board.occupied() & next.bitboard() != cozy_chess::BitBoard::EMPTY {
            return false;
        }
        square = next;
    }
    false
}

fn score_uci(score: i32) -> String {
    if score.abs() > MATE - 1000 {
        format!(
            "mate {}",
            if score > 0 {
                (MATE - score + 1) / 2
            } else {
                -(MATE + score + 1) / 2
            }
        )
    } else {
        format!("cp {}", score)
    }
}

#[cfg(test)]
mod tests {
    use super::Searcher;
    use cozy_chess::Board;

    fn insufficient(fen: &str) -> bool {
        Searcher::insufficient_material(&fen.parse::<Board>().unwrap())
    }

    #[test]
    fn insufficient_material_detects_dead_positions() {
        // Bare kings and a single minor cannot mate.
        assert!(insufficient("8/8/8/4k3/8/8/8/4K3 w - - 0 1"));
        assert!(insufficient("8/8/8/4k3/8/8/8/4KB2 w - - 0 1"));
        assert!(insufficient("8/8/8/4k3/8/8/8/4KN2 w - - 0 1"));
        // Single bishops on the same colour complex are a dead draw.
        assert!(insufficient("2b5/8/8/4k3/8/8/8/4KB2 w - - 0 1"));
    }

    #[test]
    fn insufficient_material_rejects_winning_or_uneven_material() {
        // Opposite-coloured single bishops can still hide a mate.
        assert!(!insufficient("5b2/8/8/4k3/8/8/8/4KB2 w - - 0 1"));
        // Two knights for one side (and a rook/pawn) are not automatic draws.
        assert!(!insufficient("8/8/8/4k3/8/8/8/2N1KN2 w - - 0 1"));
        assert!(!insufficient("8/8/8/4k3/8/8/8/4KR2 w - - 0 1"));
        assert!(!insufficient("8/8/8/4k3/8/8/4P3/4K3 w - - 0 1"));
    }
}
