<<<<<<< HEAD

use cozy_chess::{util, Board, Move, MoveParseError, Piece};

/// Parse standard UCI notation.
///
/// Standard UCI castling notation:
/// - e1g1: White kingside
/// - e1c1: White queenside
/// - e8g8: Black kingside
/// - e8c8: Black queenside
///
/// cozy-chess internally represents castling as the king moving
/// to the rook's original square.
pub fn parse_uci_move(
    board: &Board,
    text: &str,
) -> Result<Move, MoveParseError> {
    util::parse_uci_move(board, text)
}

/// Convert a cozy-chess move into standard UCI notation.
=======
use cozy_chess::{util, Board, Move, MoveParseError, Piece};

/// Parse standard UCI notation, translating castling into cozy-chess's internal form.
pub fn parse_uci_move(board: &Board, text: &str) -> Result<Move, MoveParseError> {
    util::parse_uci_move(board, text)
}

/// Format a move in standard UCI notation (e1g1 for kingside castling).
>>>>>>> origin/master
pub fn format_uci_move(board: &Board, mv: Move) -> String {
    util::display_uci_move(board, mv).to_string()
}

<<<<<<< HEAD
/// Determine whether a move is castling.
pub fn is_castling(board: &Board, mv: Move) -> bool {
    board.piece_on(mv.from) == Some(Piece::King)
        && board.piece_on(mv.to) == Some(Piece::Rook)
        && board.color_on(mv.from) == board.color_on(mv.to)
}

/// Determine whether a move is en passant.
=======
>>>>>>> origin/master
pub fn is_en_passant(board: &Board, mv: Move) -> bool {
    board.piece_on(mv.from) == Some(Piece::Pawn)
        && board.piece_on(mv.to).is_none()
        && board.en_passant() == Some(mv.to.file())
}

<<<<<<< HEAD
/// Determine whether a move captures an opponent's piece.
pub fn is_capture(board: &Board, mv: Move) -> bool {
    if is_castling(board, mv) {
        return false;
    }

    match board.piece_on(mv.to) {
        Some(_) => board.color_on(mv.from) != board.color_on(mv.to),
=======
/// cozy-chess encodes castling as the king moving onto its own rook's square
/// (king-captures-rook). Detect that pattern so castling is never mistaken
/// for a capture or an attack on the rook.
pub fn is_castling(board: &Board, mv: Move) -> bool {
    board.piece_on(mv.from) == Some(Piece::King) && board.color_on(mv.to) == board.color_on(mv.from)
}

pub fn is_capture(board: &Board, mv: Move) -> bool {
    match board.piece_on(mv.to) {
        // A same-colored piece on the target square means castling, not a capture.
        Some(_) => board.color_on(mv.to) != board.color_on(mv.from),
>>>>>>> origin/master
        None => is_en_passant(board, mv),
    }
}

<<<<<<< HEAD
/// Apply a legal move to the board.
///
/// cozy-chess handles castling, en passant, promotions,
/// rook movement, and other special rules internally.
#[allow(dead_code)]
pub fn play_move(board: &mut Board, mv: Move) -> bool {
    board.try_play(mv).is_ok()
}

/// Parse and execute a UCI move.
///
/// Returns false if the move is invalid or illegal.
#[allow(dead_code)]
pub fn play_uci_move(board: &mut Board, text: &str) -> bool {
    let mv = match parse_uci_move(board, text) {
        Ok(mv) => mv,
        Err(_) => return false,
    };

    play_move(board, mv)
}

/// Format a principal variation using standard UCI notation.
pub fn format_pv(board: &Board, moves: &[Move]) -> String {
    let mut position = board.clone();
    let mut formatted = Vec::with_capacity(moves.len());

    for &mv in moves {
        formatted.push(format_uci_move(&position, mv));

        if position.try_play(mv).is_err() {
            break;
        }
    }

    formatted.join(" ")
}

/// Count legal leaf nodes up to the specified depth.
=======
pub fn format_pv(board: &Board, moves: &[Move]) -> String {
    let mut position = board.clone();
    let mut formatted = Vec::with_capacity(moves.len());
    for &mv in moves {
        formatted.push(format_uci_move(&position, mv));
        position.play_unchecked(mv);
    }
    formatted.join(" ")
}

/// Count leaf nodes of the legal move tree to `depth` (perft).
///
/// Exercises the same cozy-chess generation and castling encoding the search
/// relies on, so known reference values double as an integration check.
>>>>>>> origin/master
pub fn perft(board: &Board, depth: u32) -> u64 {
    if depth == 0 {
        return 1;
    }
<<<<<<< HEAD

    let mut nodes = 0u64;

    board.generate_moves(|moves| {
        for mv in moves {
            let mut child = board.clone();

            if child.try_play(mv).is_err() {
                continue;
            }

            if depth == 1 {
                nodes += 1;
            } else {
                nodes += perft(&child, depth - 1);
            }
        }

        false
    });

=======
    let mut nodes = 0u64;
    board.generate_moves(|group| {
        for mv in group {
            let mut child = board.clone();
            child.play_unchecked(mv);
            nodes += if depth == 1 {
                1
            } else {
                perft(&child, depth - 1)
            };
        }
        false
    });
>>>>>>> origin/master
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;
<<<<<<< HEAD
    use cozy_chess::Square;

    #[test]
    fn standard_castling_notation() {
        let white: Board =
            "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1"
                .parse()
                .unwrap();

        let tests = [
            ("e1g1", Square::H1),
            ("e1c1", Square::A1),
        ];

        for (uci, expected_to) in tests {
            let mv = parse_uci_move(&white, uci).unwrap();

            assert_eq!(mv.to, expected_to);
            assert!(is_castling(&white, mv));
            assert!(!is_capture(&white, mv));
            assert_eq!(format_uci_move(&white, mv), uci);
        }

        let black: Board =
            "r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1"
                .parse()
                .unwrap();

        let tests = [
            ("e8g8", Square::H8),
            ("e8c8", Square::A8),
        ];

        for (uci, expected_to) in tests {
            let mv = parse_uci_move(&black, uci).unwrap();

            assert_eq!(mv.to, expected_to);
            assert!(is_castling(&black, mv));
            assert!(!is_capture(&black, mv));
            assert_eq!(format_uci_move(&black, mv), uci);
        }
    }

    #[test]
    fn white_kingside_castling_execution() {
        let mut board: Board =
            "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1"
                .parse()
                .unwrap();

        assert!(play_uci_move(&mut board, "e1g1"));

        assert_eq!(board.piece_on(Square::G1), Some(Piece::King));
        assert_eq!(board.piece_on(Square::F1), Some(Piece::Rook));

        assert_eq!(board.piece_on(Square::E1), None);
        assert_eq!(board.piece_on(Square::H1), None);
    }

    #[test]
    fn white_queenside_castling_execution() {
        let mut board: Board =
            "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1"
                .parse()
                .unwrap();

        assert!(play_uci_move(&mut board, "e1c1"));

        assert_eq!(board.piece_on(Square::C1), Some(Piece::King));
        assert_eq!(board.piece_on(Square::D1), Some(Piece::Rook));

        assert_eq!(board.piece_on(Square::E1), None);
        assert_eq!(board.piece_on(Square::A1), None);
    }

    #[test]
    fn black_kingside_castling_execution() {
        let mut board: Board =
            "r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1"
                .parse()
                .unwrap();

        assert!(play_uci_move(&mut board, "e8g8"));

        assert_eq!(board.piece_on(Square::G8), Some(Piece::King));
        assert_eq!(board.piece_on(Square::F8), Some(Piece::Rook));

        assert_eq!(board.piece_on(Square::E8), None);
        assert_eq!(board.piece_on(Square::H8), None);
    }

    #[test]
    fn black_queenside_castling_execution() {
        let mut board: Board =
            "r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1"
                .parse()
                .unwrap();

        assert!(play_uci_move(&mut board, "e8c8"));

        assert_eq!(board.piece_on(Square::C8), Some(Piece::King));
        assert_eq!(board.piece_on(Square::D8), Some(Piece::Rook));

        assert_eq!(board.piece_on(Square::E8), None);
        assert_eq!(board.piece_on(Square::A8), None);
    }

    #[test]
    fn castling_is_not_a_capture() {
        let board: Board =
            "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1"
                .parse()
                .unwrap();

        let mv = parse_uci_move(&board, "e1g1").unwrap();

        assert!(is_castling(&board, mv));
        assert!(!is_capture(&board, mv));
    }

    #[test]
    fn en_passant_is_a_capture() {
        let mut board: Board =
            "4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1"
                .parse()
                .unwrap();

        let mv = parse_uci_move(&board, "e5d6").unwrap();

        assert!(is_en_passant(&board, mv));
        assert!(is_capture(&board, mv));

        assert!(play_move(&mut board, mv));

=======
    use cozy_chess::{Piece, Square};
    #[test]
    fn standard_castling_notation_is_parsed_and_printed() {
        let board: Board = "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1".parse().unwrap();
        let mv = parse_uci_move(&board, "e1g1").unwrap();
        assert_eq!(mv.to, Square::H1);
        assert_eq!(format_uci_move(&board, mv), "e1g1");

        let black: Board = "r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1".parse().unwrap();
        let mv = parse_uci_move(&black, "e8c8").unwrap();
        assert_eq!(mv.to, Square::A8);
        assert_eq!(format_uci_move(&black, mv), "e8c8");
    }

    #[test]
    fn en_passant_is_a_capture_and_removes_the_pawn() {
        let mut board: Board = "4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1".parse().unwrap();
        let mv = parse_uci_move(&board, "e5d6").unwrap();
        assert!(is_en_passant(&board, mv));
        assert!(is_capture(&board, mv));
        board.play_unchecked(mv);
>>>>>>> origin/master
        assert_eq!(board.piece_on(Square::D6), Some(Piece::Pawn));
        assert_eq!(board.piece_on(Square::D5), None);
        assert_eq!(board.piece_on(Square::E5), None);
    }

    #[test]
<<<<<<< HEAD
    fn normal_capture_is_detected() {
        let board: Board =
            "4k3/8/8/8/8/8/4r3/4K3 w - - 0 1"
                .parse()
                .unwrap();

        let mv = parse_uci_move(&board, "e1e2").unwrap();

        assert!(is_capture(&board, mv));
    }

    #[test]
    fn start_position_perft() {
        let board = Board::default();

        assert_eq!(perft(&board, 1), 20);
        assert_eq!(perft(&board, 2), 400);
        assert_eq!(perft(&board, 3), 8902);
    }

    #[test]
    fn kiwipete_perft() {
        let board: Board =
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1"
                .parse()
                .unwrap();

        assert_eq!(perft(&board, 1), 48);
        assert_eq!(perft(&board, 2), 2039);
        assert_eq!(perft(&board, 3), 97862);
=======
    fn castling_is_not_a_capture() {
        // cozy-chess encodes castling as king-takes-rook; the target square
        // holds our own rook, which must not be counted as a capture.
        let board: Board = "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1".parse().unwrap();
        let white_kingside = parse_uci_move(&board, "e1g1").unwrap();
        assert!(is_castling(&board, white_kingside));
        assert!(!is_capture(&board, white_kingside));

        let white_queenside = parse_uci_move(&board, "e1c1").unwrap();
        assert!(is_castling(&board, white_queenside));
        assert!(!is_capture(&board, white_queenside));

        let black: Board = "r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1".parse().unwrap();
        let black_kingside = parse_uci_move(&black, "e8g8").unwrap();
        assert!(is_castling(&black, black_kingside));
        assert!(!is_capture(&black, black_kingside));

        // Real captures still count.
        let capture: Board = "r3k2r/8/8/8/8/8/8/R3KQ1R w KQkq - 0 1".parse().unwrap();
        let rxh8 = parse_uci_move(&capture, "h1h8").unwrap();
        assert!(!is_castling(&capture, rxh8));
        assert!(is_capture(&capture, rxh8));

        // Quiet moves stay quiet.
        let quiet = parse_uci_move(&board, "a1b1").unwrap();
        assert!(!is_castling(&board, quiet));
        assert!(!is_capture(&board, quiet));
    }

    #[test]
    fn perft_matches_known_node_counts() {
        // Start position: 20/400/8902 (depth 4 is exercised in tests/perft.rs).
        let start = Board::default();
        assert_eq!(perft(&start, 1), 20);
        assert_eq!(perft(&start, 2), 400);
        assert_eq!(perft(&start, 3), 8902);

        // Kiwipete: castling, en passant and promotions all in play.
        let kiwi: Board = "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1"
            .parse()
            .unwrap();
        assert_eq!(perft(&kiwi, 1), 48);
        assert_eq!(perft(&kiwi, 2), 2039);
        assert_eq!(perft(&kiwi, 3), 97862);
>>>>>>> origin/master
    }
}
