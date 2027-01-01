// ScreenCaptureKit display + system-audio recorder for live A/V sync measurement.
//
// Writes per-captured-frame presentation timestamps and sampled mean luma
// (BGRA), plus mono float32 system audio with per-buffer PTS metadata. Both
// timestamps come from CMSampleBuffer presentation time in the same capture
// clock, so offsets are not limited to callback arrival jitter.
//
// Build:
//   swiftc -O -swift-version 5 -framework ScreenCaptureKit -framework CoreMedia \
//     -framework CoreVideo -framework CoreGraphics -framework AudioToolbox \
//     scripts/screen-quality/avsync_macos.swift -o /tmp/avsync_macos

import Foundation
import ScreenCaptureKit
import CoreMedia
import CoreVideo
import CoreGraphics
import AudioToolbox

func die(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    exit(1)
}

struct Options {
    var duration: Double = 30.0
    var fps: Int32 = 30
    var prefix: String = "/tmp/avsync-live/capture"
    var audioOnly: Bool = false
}

func parseOptions() -> Options {
    var opts = Options()
    var args = Array(CommandLine.arguments.dropFirst())
    while !args.isEmpty {
        let arg = args.removeFirst()
        switch arg {
        case "--duration":
            guard let v = args.first, let d = Double(v) else { die("--duration requires seconds") }
            args.removeFirst()
            opts.duration = d
        case "--fps":
            guard let v = args.first, let f = Int32(v) else { die("--fps requires integer") }
            args.removeFirst()
            opts.fps = f
        case "--out":
            guard let v = args.first else { die("--out requires path prefix") }
            args.removeFirst()
            opts.prefix = v
        case "--help", "-h":
            print("usage: avsync_macos [--duration seconds] [--fps n] [--out prefix]")
            exit(0)
        default:
            die("unknown argument: \(arg)")
        }
    }
    return opts
}

func jsonNumber(_ value: Double) -> String {
    if value.isFinite { return String(format: "%.6f", value) }
    return "null"
}

final class Recorder: NSObject, SCStreamOutput, SCStreamDelegate {
    let opts: Options
    let framesHandle: FileHandle
    let buffersHandle: FileHandle
    let audioHandle: FileHandle
    let audioQueue = DispatchQueue(label: "avsync.audio")
    let screenQueue = DispatchQueue(label: "avsync.screen")

    var videoPTS: [Double] = []
    var audioPTS: [Double] = []
    var audioSampleCount: Int = 0
    var audioFormatDesc: String = ""
    var screenFrames: Int = 0
    var screenCompleteFrames: Int = 0
    var audioBuffers: Int = 0
    var audioPeak: Float = 0
    var screenError: String?
    var audioError: String?
    var displayID: UInt32 = 0
    var displayWidth: Int = 0
    var displayHeight: Int = 0
    var configWidth: Int = 0
    var configHeight: Int = 0
    var pixelFormat: UInt32 = 0

    init(opts: Options) {
        self.opts = opts
        let fm = FileManager.default
        let dir = (opts.prefix as NSString).deletingLastPathComponent
        if !dir.isEmpty {
            try? fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
        }
        for suffix in [".frames.jsonl", ".audio.buffers.jsonl", ".audio.f32"] {
            let path = opts.prefix + suffix
            fm.createFile(atPath: path, contents: nil)
        }
        framesHandle = FileHandle(forWritingAtPath: opts.prefix + ".frames.jsonl")!
        buffersHandle = FileHandle(forWritingAtPath: opts.prefix + ".audio.buffers.jsonl")!
        audioHandle = FileHandle(forWritingAtPath: opts.prefix + ".audio.f32")!
        super.init()
    }

    func writeLine(_ handle: FileHandle, _ line: String) {
        if let data = (line + "\n").data(using: .utf8) {
            handle.write(data)
        }
    }

    func handleScreen(_ sampleBuffer: CMSampleBuffer) {
        let pts = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sampleBuffer))
        var statusValue: Int = -1
        var displayTimeSec: Double?
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
           let first = attachments.first {
            if let raw = first[SCStreamFrameInfo.status] as? Int {
                statusValue = raw
            }
            if let raw = first[SCStreamFrameInfo.displayTime] as? NSNumber {
                let ticks = raw.uint64Value
                var info = mach_timebase_info_data_t()
                mach_timebase_info(&info)
                if info.denom != 0 {
                    displayTimeSec = Double(ticks) * Double(info.numer) / Double(info.denom) / 1e9
                }
            }
        }
        screenFrames += 1
        let displayTimeJSON = displayTimeSec.map { jsonNumber($0) } ?? "null"
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else {
            writeLine(framesHandle, "{\"pts\": \(jsonNumber(pts)), \"display_time\": \(displayTimeJSON), \"luma\": null, \"status\": \(statusValue)}")
            return
        }
        let isComplete = statusValue < 0 || statusValue == SCFrameStatus.complete.rawValue
        if !isComplete {
            writeLine(framesHandle, "{\"pts\": \(jsonNumber(pts)), \"display_time\": \(displayTimeJSON), \"luma\": null, \"status\": \(statusValue)}")
            return
        }
        let lockStatus = CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }
        guard lockStatus == kCVReturnSuccess,
              let base = CVPixelBufferGetBaseAddress(pixelBuffer) else {
            writeLine(framesHandle, "{\"pts\": \(jsonNumber(pts)), \"luma\": null, \"status\": \(statusValue)}")
            return
        }
        let w = CVPixelBufferGetWidth(pixelBuffer)
        let h = CVPixelBufferGetHeight(pixelBuffer)
        let bpr = CVPixelBufferGetBytesPerRow(pixelBuffer)
        let format = CVPixelBufferGetPixelFormatType(pixelBuffer)
        if format != kCVPixelFormatType_32BGRA || CVPixelBufferGetPlaneCount(pixelBuffer) != 0 {
            screenError = "unexpected pixel format \(format) planes \(CVPixelBufferGetPlaneCount(pixelBuffer))"
            writeLine(framesHandle, "{\"pts\": \(jsonNumber(pts)), \"display_time\": \(displayTimeJSON), \"luma\": null, \"status\": \(statusValue)}")
            return
        }
        let bytes = base.assumingMemoryBound(to: UInt8.self)
        let gridX = 64
        let gridY = 36
        var sum = 0.0
        for gy in 0..<gridY {
            let y = min(h - 1, (gy * h + h / 2) / gridY)
            let row = y * bpr
            for gx in 0..<gridX {
                let x = min(w - 1, (gx * w + w / 2) / gridX)
                let off = row + x * 4
                let b = Double(bytes[off])
                let g = Double(bytes[off + 1])
                let r = Double(bytes[off + 2])
                sum += 0.0722 * b + 0.7152 * g + 0.2126 * r
            }
        }
        let luma = sum / Double(gridX * gridY)
        screenCompleteFrames += 1
        videoPTS.append(pts)
        writeLine(framesHandle, "{\"pts\": \(jsonNumber(pts)), \"display_time\": \(displayTimeJSON), \"luma\": \(String(format: "%.3f", luma)), \"status\": \(statusValue), \"w\": \(w), \"h\": \(h)}")
    }

    func handleAudio(_ sampleBuffer: CMSampleBuffer) {
        let pts = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sampleBuffer))
        guard let fmt = CMSampleBufferGetFormatDescription(sampleBuffer),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(fmt) else {
            audioError = "audio sample without format description"
            return
        }
        let asbd = asbdPtr.pointee
        let channels = Int(asbd.mChannelsPerFrame)
        let nonInterleaved = (asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0
        let isFloat = (asbd.mFormatFlags & kAudioFormatFlagIsFloat) != 0
        let bits = Int(asbd.mBitsPerChannel)
        let numBuffers = nonInterleaved ? channels : 1
        let ablSize = MemoryLayout<AudioBufferList>.size + max(0, numBuffers - 1) * MemoryLayout<AudioBuffer>.size
        let raw = UnsafeMutableRawPointer.allocate(byteCount: ablSize, alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { raw.deallocate() }
        var blockBuffer: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: nil,
            bufferListOut: raw.assumingMemoryBound(to: AudioBufferList.self),
            bufferListSize: ablSize,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &blockBuffer
        )
        guard status == noErr else {
            audioError = "CMSampleBufferGetAudioBufferList failed \(status)"
            return
        }
        let abl = UnsafeMutableAudioBufferListPointer(raw.assumingMemoryBound(to: AudioBufferList.self))
        let frames = Int(CMSampleBufferGetNumSamples(sampleBuffer))
        if frames <= 0 { return }
        var accum = [Float](repeating: 0, count: frames)
        var weights = [Float](repeating: 0, count: frames)
        for buffer in abl {
            guard let data = buffer.mData else { continue }
            let chInBuf = nonInterleaved ? 1 : channels
            if chInBuf <= 0 { continue }
            let sampleBytes = bits / 8
            let availableFrames = Int(buffer.mDataByteSize) / max(1, sampleBytes * chInBuf)
            let n = min(frames, availableFrames)
            if n <= 0 { continue }
            if isFloat && bits == 32 {
                let p = data.assumingMemoryBound(to: Float32.self)
                for f in 0..<n {
                    var s: Float32 = 0
                    for c in 0..<chInBuf { s += p[f * chInBuf + c] }
                    accum[f] += s
                    weights[f] += Float(chInBuf)
                }
            } else if !isFloat && bits == 16 {
                let p = data.assumingMemoryBound(to: Int16.self)
                for f in 0..<n {
                    var s: Float32 = 0
                    for c in 0..<chInBuf { s += Float(p[f * chInBuf + c]) / 32768.0 }
                    accum[f] += s
                    weights[f] += Float(chInBuf)
                }
            } else if !isFloat && bits == 32 {
                let p = data.assumingMemoryBound(to: Int32.self)
                for f in 0..<n {
                    var s: Float32 = 0
                    for c in 0..<chInBuf { s += Float(p[f * chInBuf + c]) / 2147483648.0 }
                    accum[f] += s
                    weights[f] += Float(chInBuf)
                }
            } else {
                audioError = "unsupported audio format flags=\(asbd.mFormatFlags) bits=\(bits)"
                return
            }
        }
        var mono = [Float](repeating: 0, count: frames)
        var peak: Float = 0
        for f in 0..<frames {
            let v = weights[f] > 0 ? accum[f] / weights[f] : 0
            mono[f] = v
            let a = abs(v)
            if a > peak { peak = a }
        }
        if peak > audioPeak { audioPeak = peak }
        mono.withUnsafeBufferPointer { ptr in
            audioHandle.write(Data(buffer: ptr))
        }
        audioPTS.append(pts)
        audioSampleCount += frames
        audioBuffers += 1
        audioFormatDesc = "float=\(isFloat) bits=\(bits) channels=\(channels) nonInterleaved=\(nonInterleaved) rate=\(asbd.mSampleRate) flags=\(asbd.mFormatFlags)"
        writeLine(buffersHandle, "{\"pts\": \(jsonNumber(pts)), \"samples\": \(frames), \"channels\": \(channels), \"interleaved\": \(!nonInterleaved), \"rate\": \(String(format: "%.3f", asbd.mSampleRate)), \"float\": \(isFloat), \"bits\": \(bits), \"peak\": \(String(format: "%.6f", peak))}")
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        switch type {
        case .screen:
            handleScreen(sampleBuffer)
        case .audio:
            handleAudio(sampleBuffer)
        default:
            break
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        FileHandle.standardError.write("SCStream stopped: \(error.localizedDescription)\n".data(using: .utf8)!)
    }

    func writeMeta(elapsed: Double, startedAt: String, stoppedReason: String) {
        var firstVideo: Any = NSNull()
        var lastVideo: Any = NSNull()
        if let f = videoPTS.first { firstVideo = f }
        if let l = videoPTS.last { lastVideo = l }
        var firstAudio: Any = NSNull()
        var lastAudio: Any = NSNull()
        if let f = audioPTS.first { firstAudio = f }
        if let l = audioPTS.last { lastAudio = l }
        let meta: [String: Any] = [
            "kind": "sck-live-capture",
            "display_id": displayID,
            "display_width": displayWidth,
            "display_height": displayHeight,
            "config_width": configWidth,
            "config_height": configHeight,
            "pixel_format": pixelFormat,
            "fps": Int(opts.fps),
            "requested_duration_s": opts.duration,
            "elapsed_wall_s": elapsed,
            "started_at": startedAt,
            "stopped_reason": stoppedReason,
            "screen_callbacks": screenFrames,
            "screen_complete_frames": screenCompleteFrames,
            "audio_buffers": audioBuffers,
            "audio_samples": audioSampleCount,
            "audio_peak": audioPeak,
            "audio_format": audioFormatDesc,
            "screen_error": screenError as Any? ?? NSNull(),
            "audio_error": audioError as Any? ?? NSNull(),
            "first_video_pts": firstVideo,
            "last_video_pts": lastVideo,
            "first_audio_pts": firstAudio,
            "last_audio_pts": lastAudio,
            "stream_clock_note": "pts values are CMSampleBuffer presentation times in seconds, same SCStream clock for screen and audio"
        ]
        if let data = try? JSONSerialization.data(withJSONObject: meta, options: [.prettyPrinted, .sortedKeys]),
           let text = String(data: data, encoding: .utf8) {
            try? (text + "\n").write(toFile: opts.prefix + ".meta.json", atomically: true, encoding: .utf8)
        }
    }
}

func main() {
    let opts = parseOptions()
    if !CGPreflightScreenCaptureAccess() {
        // Still attempt SCK below; TCC can attribute permission to the parent terminal.
        FileHandle.standardError.write("warning: CGPreflightScreenCaptureAccess() is false; attempting ScreenCaptureKit anyway\n".data(using: .utf8)!)
    }

    var contentResult: Result<SCShareableContent, Error>?
    let contentSem = DispatchSemaphore(value: 0)
    Task {
        do {
            let content = try await SCShareableContent.current
            contentResult = .success(content)
        } catch {
            contentResult = .failure(error)
        }
        contentSem.signal()
    }
    if contentSem.wait(timeout: .now() + 15) == .timedOut {
        die("timed out getting shareable content (Screen Recording permission?)")
    }
    guard let content = try? contentResult?.get() else {
        if case .failure(let error)? = contentResult {
            die("shareable content failed: \(error.localizedDescription)")
        }
        die("shareable content failed")
    }
    let mainID = CGMainDisplayID()
    guard let display = content.displays.first(where: { $0.displayID == mainID }) ?? content.displays.first else {
        die("no display found; check Screen Recording permission")
    }

    let config = SCStreamConfiguration()
    config.width = display.width
    config.height = display.height
    config.minimumFrameInterval = CMTime(value: 1, timescale: opts.fps)
    config.queueDepth = 6
    config.pixelFormat = UInt32(kCVPixelFormatType_32BGRA)
    config.showsCursor = false
    config.scalesToFit = false
    config.capturesAudio = true
    config.sampleRate = 48000
    config.channelCount = 2
    config.excludesCurrentProcessAudio = false

    let filter = SCContentFilter(display: display, excludingWindows: [])
    let recorder = Recorder(opts: opts)
    recorder.displayID = display.displayID
    recorder.displayWidth = display.width
    recorder.displayHeight = display.height
    recorder.configWidth = config.width
    recorder.configHeight = config.height
    recorder.pixelFormat = config.pixelFormat

    let stream = SCStream(filter: filter, configuration: config, delegate: recorder)
    do {
        try stream.addStreamOutput(recorder, type: .screen, sampleHandlerQueue: recorder.screenQueue)
        try stream.addStreamOutput(recorder, type: .audio, sampleHandlerQueue: recorder.audioQueue)
    } catch {
        die("addStreamOutput failed: \(error.localizedDescription)")
    }

    var startError: Error?
    let startSem = DispatchSemaphore(value: 0)
    stream.startCapture { error in
        startError = error
        startSem.signal()
    }
    startSem.wait()
    if let error = startError {
        die("startCapture failed: \(error.localizedDescription) (Screen & System Audio Recording permission?)")
    }
    // Signal readiness on stdout so the harness can launch the stimulus after capture is live.
    print("CAPTURING display=\(display.displayID) \(display.width)x\(display.height)")
    fflush(stdout)

    signal(SIGINT, SIG_IGN)
    signal(SIGTERM, SIG_IGN)
    var stopRequested = false
    let sigint = DispatchSource.makeSignalSource(signal: SIGINT, queue: .main)
    let sigterm = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
    sigint.setEventHandler { stopRequested = true }
    sigterm.setEventHandler { stopRequested = true }
    sigint.resume()
    sigterm.resume()

    let startedWall = Date()
    let formatter = ISO8601DateFormatter()
    let startedAt = formatter.string(from: startedWall)
    var reason = "duration"
    while !stopRequested && Date().timeIntervalSince(startedWall) < opts.duration {
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    }
    if stopRequested { reason = "signal" }
    let elapsed = Date().timeIntervalSince(startedWall)

    let stopSem = DispatchSemaphore(value: 0)
    stream.stopCapture { _ in stopSem.signal() }
    _ = stopSem.wait(timeout: .now() + 6)
    recorder.screenQueue.sync {}
    recorder.audioQueue.sync {}
    try? recorder.framesHandle.synchronize()
    try? recorder.buffersHandle.synchronize()
    try? recorder.audioHandle.synchronize()
    recorder.framesHandle.closeFile()
    recorder.buffersHandle.closeFile()
    recorder.audioHandle.closeFile()
    recorder.writeMeta(elapsed: elapsed, startedAt: startedAt, stoppedReason: reason)
    print("STOPPED reason=\(reason) elapsed=\(String(format: "%.3f", elapsed)) screen_frames=\(recorder.screenCompleteFrames) audio_buffers=\(recorder.audioBuffers) audio_samples=\(recorder.audioSampleCount) audio_peak=\(String(format: "%.4f", recorder.audioPeak))")
}

main()
