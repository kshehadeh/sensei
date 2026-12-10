import AVFoundation
import CoreMedia
import Foundation
import Speech

// The Rust caller holds the context alive until the bridge returns. The input
// and output callbacks can run concurrently and have separate Rust state.
public typealias SpeechOutput = @convention(c) (
    UnsafeMutableRawPointer?, Int32, Double, Double, UnsafePointer<CChar>
) -> Void
public typealias SpeechInput = @convention(c) (
    UnsafeMutableRawPointer?, UnsafeMutablePointer<Int16>, Int32
) -> Int32

private struct Bridge: @unchecked Sendable {
    let context: UnsafeMutableRawPointer?
    let output: SpeechOutput
    let input: SpeechInput?

    func send(_ kind: Int32, _ text: String, start: Double = 0, end: Double = 0) {
        text.withCString { output(context, kind, start, end, $0) }
    }
}

private struct SpeechFailure: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

@_cdecl("sensei_speech")
public func senseiSpeech(
    _ mode: Int32, _ path: UnsafePointer<CChar>?, _ context: UnsafeMutableRawPointer?,
    _ output: SpeechOutput, _ input: SpeechInput?
) {
    let bridge = Bridge(context: context, output: output, input: input)
    guard #available(macOS 26.0, *) else {
        bridge.send(0, "Requires macOS 26 or later")
        return
    }
    let file = path.map { URL(fileURLWithPath: String(cString: $0)) }
    let done = DispatchSemaphore(value: 0)
    Task.detached {
        defer { done.signal() }
        do {
            try await transcribe(mode, file: file, bridge: bridge)
        } catch {
            bridge.send(0, error.localizedDescription)
        }
    }
    done.wait()
}

@available(macOS 26.0, *)
private func transcribe(_ mode: Int32, file: URL?, bridge: Bridge) async throws {
    guard SpeechTranscriber.isAvailable else {
        throw SpeechFailure("Apple transcription is unavailable on this Mac")
    }
    let language = Locale.preferredLanguages.first.map { Locale(identifier: $0) } ?? .current
    guard let locale = await SpeechTranscriber.supportedLocale(equivalentTo: language) else {
        throw SpeechFailure("Apple transcription does not support your preferred language (\(language.identifier))")
    }
    let live = bridge.input != nil
    let transcriber = SpeechTranscriber(
        locale: locale, preset: live ? .progressiveTranscription : .transcription
    )
    let modules = [transcriber]
    let status = await AssetInventory.status(forModules: modules)
    if status == .unsupported {
        throw SpeechFailure("Apple transcription is unavailable for \(locale.identifier)")
    }
    if mode == 0 { return }
    if status != .installed {
        bridge.send(1, "Downloading Apple’s speech model…")
        if let request = try await AssetInventory.assetInstallationRequest(supporting: modules) {
            try await request.downloadAndInstall()
        }
        guard await AssetInventory.status(forModules: modules) == .installed else {
            throw SpeechFailure("Apple’s speech model is not installed")
        }
    }
    bridge.send(1, "Transcribing…")

    let analyzer = SpeechAnalyzer(modules: modules)
    async let results: Void = collect(transcriber, bridge: bridge)
    do {
        let lastSample: CMTime?
        if let file {
            lastSample = try await analyzer.analyzeSequence(from: AVAudioFile(forReading: file))
        } else {
            guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: modules) else {
                throw SpeechFailure("No compatible speech audio format")
            }
            let buffers = try LiveBuffers(format: format, bridge: bridge)
            let input = AsyncThrowingStream<AnalyzerInput, Error>(unfolding: {
                try await buffers.next()
            })
            lastSample = try await analyzer.analyzeSequence(input)
        }
        if let lastSample {
            try await analyzer.finalizeAndFinish(through: lastSample)
        } else {
            await analyzer.cancelAndFinishNow()
        }
        try await results
    } catch {
        await analyzer.cancelAndFinishNow()
        throw error
    }
}

@available(macOS 26.0, *)
private func collect(_ transcriber: SpeechTranscriber, bridge: Bridge) async throws {
    for try await result in transcriber.results {
        bridge.send(
            result.isFinal ? 3 : 2, String(result.text.characters),
            start: result.range.start.seconds, end: result.range.end.seconds
        )
    }
}

// Supply the analyzer on demand. The Rust reader waits for the WAV writer on
// this dispatch queue, rather than blocking a Swift concurrency executor.
@available(macOS 26.0, *)
private final class LiveBuffers: @unchecked Sendable {
    private let queue = DispatchQueue(label: "sensei.speech.audio")
    private let bridge: Bridge
    private let converter: AVAudioConverter
    private let source: AVAudioPCMBuffer
    private let format: AVAudioFormat

    init(format: AVAudioFormat, bridge: Bridge) throws {
        guard
            let inputFormat = AVAudioFormat(
                commonFormat: .pcmFormatInt16, sampleRate: 48_000, channels: 2, interleaved: true
            ),
            let converter = AVAudioConverter(from: inputFormat, to: format),
            let source = AVAudioPCMBuffer(pcmFormat: inputFormat, frameCapacity: 8192)
        else { throw SpeechFailure("Cannot convert recording audio for transcription") }
        self.bridge = bridge
        self.converter = converter
        self.source = source
        self.format = format
    }

    func next() async throws -> AnalyzerInput? {
        try await withCheckedThrowingContinuation { continuation in
            queue.async {
                continuation.resume(with: Result { try self.convert() })
            }
        }
    }

    private func convert() throws -> AnalyzerInput? {
        guard let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 4096) else {
            throw SpeechFailure("Cannot allocate transcription audio buffer")
        }
        var conversionError: NSError?
        var readFailed = false
        let status = converter.convert(to: output, error: &conversionError) { packets, status in
            let capacity = min(packets, self.source.frameCapacity)
            let frames = self.bridge.input!(
                self.bridge.context, self.source.int16ChannelData![0], Int32(capacity)
            )
            if frames <= 0 {
                readFailed = frames < 0
                status.pointee = .endOfStream
                return nil
            }
            self.source.frameLength = AVAudioFrameCount(frames)
            status.pointee = .haveData
            return self.source
        }
        if readFailed { throw SpeechFailure("Cannot read audio for live transcription") }
        if let conversionError { throw conversionError }
        if status == .error { throw SpeechFailure("Cannot convert live audio for transcription") }
        return output.frameLength > 0 ? AnalyzerInput(buffer: output) : nil
    }
}
