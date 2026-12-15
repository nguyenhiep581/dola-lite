import AppKit

struct SelectionSnapshot: Equatable {
    let text: String
    let bounds: NSRect?
    let sourcePID: pid_t
    let range: NSRange?

    init(text: String, bounds: NSRect?, sourcePID: pid_t, range: NSRange? = nil) {
        self.text = text
        self.bounds = bounds
        self.sourcePID = sourcePID
        self.range = range
    }

    func isEquivalent(to other: SelectionSnapshot, boundsTolerance: CGFloat = 2.0) -> Bool {
        guard sourcePID == other.sourcePID, text == other.text, range == other.range else {
            return false
        }
        switch (bounds, other.bounds) {
        case (.none, .none):
            return true
        case let (.some(lhs), .some(rhs)):
            return abs(lhs.minX - rhs.minX) <= boundsTolerance
                && abs(lhs.minY - rhs.minY) <= boundsTolerance
                && abs(lhs.width - rhs.width) <= boundsTolerance
                && abs(lhs.height - rhs.height) <= boundsTolerance
        default:
            return false
        }
    }
}

enum SelectionRead: Equatable {
    case selection(SelectionSnapshot)
    case noSelection
    case transientError(sourcePID: pid_t?)
}

enum SelectionFilter {
    static func sanitize(_ text: String, minimum: Int = 5, cjkMinimum: Int = 2, maximum: Int = 10_000) -> String? {
        guard minimum > 0, cjkMinimum > 0, maximum >= min(minimum, cjkMinimum) else { return nil }
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return nil }
        let bounded = String(clean.prefix(maximum))

        var charCount = 0
        var alphabeticCount = 0
        var hasCJK = false
        for character in bounded {
            charCount += 1
            var charHasAlpha = false
            for scalar in character.unicodeScalars {
                let isAlpha = scalar.properties.isAlphabetic
                if isAlpha {
                    charHasAlpha = true
                    if isCJKScalar(scalar.value) { hasCJK = true }
                }
            }
            if charHasAlpha { alphabeticCount += 1 }
        }

        let meetsGeneral = charCount >= minimum && alphabeticCount >= 1
        let meetsCJKException = hasCJK && charCount >= cjkMinimum && alphabeticCount >= cjkMinimum
        guard meetsGeneral || meetsCJKException else { return nil }
        return bounded
    }

    private static func isCJKScalar(_ value: UInt32) -> Bool {
        switch value {
        case 0x3040...0x309F,  // Hiragana
             0x30A0...0x30FF,  // Katakana
             0x3100...0x312F,  // Bopomofo
             0x31A0...0x31BF,  // Bopomofo Extended
             0x31F0...0x31FF,  // Katakana Phonetic Extensions
             0x3400...0x4DBF,  // CJK Unified Ideographs Extension A
             0x4E00...0x9FFF,  // CJK Unified Ideographs
             0xF900...0xFAFF,  // CJK Compatibility Ideographs
             0x1100...0x11FF,  // Hangul Jamo
             0x3130...0x318F,  // Hangul Compatibility Jamo
             0xA960...0xA97F,  // Hangul Jamo Extended-A
             0xAC00...0xD7AF,  // Hangul Syllables
             0xD7B0...0xD7FF,  // Hangul Jamo Extended-B
             0xFF66...0xFF9F,  // Halfwidth Katakana
             0xFFA0...0xFFDC,  // Halfwidth Hangul
             0x1AFF0...0x1B16F, // Kana Extended-B / Supplement / Extended-A / Small Kana
             0x20000...0x2EE5F, // CJK Extensions B-F & Extension I
             0x2F800...0x2FA1F, // CJK Compatibility Ideographs Supplement
             0x30000...0x323AF: // CJK Extensions G-H
            return true
        default:
            return false
        }
    }
}

/// A stable observation is published once; repeated polling does not extend its deadline.
struct SelectionDebouncer {
    struct Change: Equatable { let snapshot: SelectionSnapshot? }
    let interval: TimeInterval
    let clearInterval: TimeInterval
    let transientGraceInterval: TimeInterval
    private(set) var published: SelectionSnapshot?
    private var pending: SelectionSnapshot?
    private var changedAt: TimeInterval = 0
    private var missingSince: TimeInterval?

    init(interval: TimeInterval = 0.4, clearInterval: TimeInterval = 0, transientGraceInterval: TimeInterval = 1.2) {
        self.interval = interval
        self.clearInterval = clearInterval
        self.transientGraceInterval = transientGraceInterval
    }

    mutating func observe(_ snapshot: SelectionSnapshot?, at now: TimeInterval) -> Change? {
        observe(snapshot.map(SelectionRead.selection) ?? .noSelection, at: now)
    }

    mutating func observe(_ read: SelectionRead, at now: TimeInterval) -> Change? {
        switch read {
        case let .selection(snapshot):
            missingSince = nil
            if let publishedPID = published?.sourcePID, publishedPID != snapshot.sourcePID {
                published = nil
                pending = snapshot
                changedAt = now
                return Change(snapshot: nil)
            }
            if pending.map({ !$0.isEquivalent(to: snapshot) }) ?? true {
                pending = snapshot
                changedAt = now
            }
            if published.map({ $0.isEquivalent(to: snapshot) }) ?? false {
                return nil
            }
            guard now - changedAt >= interval else { return nil }
            published = snapshot
            return Change(snapshot: snapshot)

        case .noSelection:
            pending = nil
            guard published != nil else {
                missingSince = nil
                return nil
            }
            if clearInterval <= 0 {
                published = nil
                missingSince = nil
                return Change(snapshot: nil)
            }
            let since = missingSince ?? now
            missingSince = since
            guard now - since >= clearInterval else { return nil }
            published = nil
            missingSince = nil
            return Change(snapshot: nil)

        case let .transientError(pid):
            pending = nil
            guard let active = published else {
                missingSince = nil
                return nil
            }
            let grace: TimeInterval
            if let pid, pid != active.sourcePID {
                grace = max(clearInterval, interval)
            } else {
                // Bounded tolerance so brief Jira DOM hiccups survive without leaving ghost pills forever.
                grace = max(transientGraceInterval, max(clearInterval, interval))
            }
            let since = missingSince ?? now
            missingSince = since
            guard grace <= 0 || now - since >= grace else { return nil }
            published = nil
            missingSince = nil
            return Change(snapshot: nil)
        }
    }

    mutating func reset() {
        pending = nil
        published = nil
        changedAt = 0
        missingSince = nil
    }
}
