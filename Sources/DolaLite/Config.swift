import Foundation

enum Config {
    static let targetLanguage = "vi"
    static let selectionDebounceMs: Int = 400
    static let minSelectionLength = 5
    static let maxSelectionLength = 10_000
    static let streamTimeoutSec: TimeInterval = 60
    static let pollIntervalMs: Double = 0.3
}
