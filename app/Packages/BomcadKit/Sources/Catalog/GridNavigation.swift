/// A direction an arrow key moves the selection in a grid of tiles.
enum GridMove: Sendable {
    case left, right, up, down
}

/// The tile an arrow key moves to in a grid of sections, each starting on a new row and filled
/// `columns` across. Positions count through every section's tiles in order. Up and down keep
/// the column, landing on the last tile of a shorter row. Nil when there is nowhere to go.
func move(_ direction: GridMove, from position: Int, sectionSizes: [Int], columns: Int) -> Int? {
    let columns = max(columns, 1)
    var rows: [(start: Int, count: Int)] = []
    var start = 0
    for size in sectionSizes {
        var offset = 0
        while offset < size {
            rows.append((start + offset, min(columns, size - offset)))
            offset += columns
        }
        start += size
    }
    guard let row = rows.firstIndex(where: { position >= $0.start && position < $0.start + $0.count }) else { return nil }
    let column = position - rows[row].start
    switch direction {
    case .left: return position > 0 ? position - 1 : nil
    case .right: return position + 1 < start ? position + 1 : nil
    case .up, .down:
        let target = direction == .up ? row - 1 : row + 1
        guard rows.indices.contains(target) else { return nil }
        return rows[target].start + min(column, rows[target].count - 1)
    }
}
