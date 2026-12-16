import Foundation

enum AppVersion {
    /// Version hiển thị trong app (lấy từ Info.plist của bundle; "dev" khi chạy ngoài bundle).
    static var current: String {
        (Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String) ?? "dev"
    }
}

enum Config {
    static let targetLanguage = "vi"
    static let selectionDebounceMs: Int = 400
    static let minSelectionLength = 5
    static let maxSelectionLength = 10_000
    static let streamTimeoutSec: TimeInterval = 60
    static let pollIntervalMs: Double = 0.3
}
