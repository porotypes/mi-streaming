// Standalone synthetic-input NVENC benchmark. Not linked into Mi Streaming.
#include <chrono>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#else
#include <dlfcn.h>
#endif
#include <cuda.h>
#include <nvEncodeAPI.h>
#include "recovery-plan.h"

namespace fs = std::filesystem;
constexpr uint32_t Width = 2560, Height = 1440, Fps = 60, Count = 240, Step = 107;
constexpr uint32_t High = 30000000, Low = 15000000;
constexpr size_t Bytes = Width * Height * 3 / 2;
using Clock = std::chrono::steady_clock;

class Module {
#ifdef _WIN32
    HMODULE handle_;
#else
    void* handle_;
#endif
public:
    explicit Module(const char* name) :
#ifdef _WIN32
        handle_(LoadLibraryExA(name, nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32))
#else
        handle_(dlopen(name, RTLD_NOW | RTLD_LOCAL))
#endif
    {
        if (!handle_) throw std::runtime_error(std::string("Missing NVIDIA driver library: ") + name);
    }
    ~Module() {
#ifdef _WIN32
        FreeLibrary(handle_);
#else
        dlclose(handle_);
#endif
    }
    Module(const Module&) = delete;
    template <typename T> T load(const char* name) {
#ifdef _WIN32
        auto symbol = GetProcAddress(handle_, name);
#else
        auto symbol = dlsym(handle_, name);
#endif
        if (!symbol) throw std::runtime_error(std::string("Missing NVIDIA driver symbol: ") + name);
        // Keep the exact SDK calling convention for the exported name.
        T entry{};
        static_assert(sizeof(entry) == sizeof(symbol), "incompatible driver symbol ABI");
        std::memcpy(&entry, &symbol, sizeof(entry));
        return entry;
    }
};

void ensure(int code, const char* action) {
    if (code != 0) throw std::runtime_error(std::string(action) + " status " + std::to_string(code));
}

class Driver {
#ifdef _WIN32
    Module cuda_{"nvcuda.dll"}, encode_{"nvEncodeAPI64.dll"};
#else
    Module cuda_{"libcuda.so.1"}, encode_{"libnvidia-encode.so.1"};
#endif
    using Version = NVENCSTATUS (NVENCAPI *)(uint32_t*);
    using Create = NVENCSTATUS (NVENCAPI *)(NV_ENCODE_API_FUNCTION_LIST*);
    decltype(&cuDevicePrimaryCtxRelease) release_ =
        cuda_.load<decltype(release_)>("cuDevicePrimaryCtxRelease_v2");
    decltype(&cuCtxSetCurrent) activate_ = cuda_.load<decltype(activate_)>("cuCtxSetCurrent");
    CUdevice device_{};
    CUcontext context_{};
public:
    NV_ENCODE_API_FUNCTION_LIST api{};
    decltype(&cuMemAlloc) alloc = cuda_.load<decltype(alloc)>("cuMemAlloc_v2");
    decltype(&cuMemFree) free = cuda_.load<decltype(free)>("cuMemFree_v2");
    decltype(&cuMemcpyHtoD) upload = cuda_.load<decltype(upload)>("cuMemcpyHtoD_v2");

    explicit Driver(int ordinal) {
        uint32_t maxVersion = 0;
        ensure(encode_.load<Version>("NvEncodeAPIGetMaxSupportedVersion")(&maxVersion), "NVENC version query");
        if (maxVersion < (NVENCAPI_MAJOR_VERSION << 4 | NVENCAPI_MINOR_VERSION))
            throw std::runtime_error("Driver does not support the NVENC API version used to build this tool");
        api.version = NV_ENCODE_API_FUNCTION_LIST_VER;
        ensure(encode_.load<Create>("NvEncodeAPICreateInstance")(&api), "NVENC entry points");
        ensure(cuda_.load<decltype(&cuInit)>("cuInit")(0), "CUDA init");
        ensure(cuda_.load<decltype(&cuDeviceGet)>("cuDeviceGet")(&device_, ordinal), "CUDA device");
        char name[256]{};
        ensure(cuda_.load<decltype(&cuDeviceGetName)>("cuDeviceGetName")(name, sizeof(name), device_), "GPU name");
        int version = 0;
        ensure(cuda_.load<decltype(&cuDriverGetVersion)>("cuDriverGetVersion")(&version), "CUDA driver version");
        std::cout << "gpu=" << name << " cuda_driver_api=" << version << " nvenc_max_api="
                  << (maxVersion >> 4) << '.' << (maxVersion & 15) << '\n';
        ensure(cuda_.load<decltype(&cuDevicePrimaryCtxRetain)>("cuDevicePrimaryCtxRetain")(&context_, device_),
               "CUDA primary context");
        const int activated = activate_(context_);
        if (activated != CUDA_SUCCESS) {
            release_(device_);
            ensure(activated, "CUDA activate");
        }
    }
    ~Driver() {
        activate_(nullptr);
        release_(device_);
    }
    CUcontext context() const { return context_; }
};

class Session {
    Driver& d_;
    void* encoder_ = nullptr;
    CUdeviceptr input_{};
    NV_ENC_REGISTERED_PTR registered_{};
    NV_ENC_OUTPUT_PTR output_{};
    NV_ENC_CONFIG cfg_{};
    NV_ENC_INITIALIZE_PARAMS init_{};

public:
    explicit Session(Driver& driver) : d_(driver) {
        NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS params{};
        params.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        params.apiVersion = NVENCAPI_VERSION;
        params.device = d_.context();
        params.deviceType = NV_ENC_DEVICE_TYPE_CUDA;
        ensure(d_.api.nvEncOpenEncodeSessionEx(&params, &encoder_), "NVENC open");
    }
    ~Session() {
        if (output_) d_.api.nvEncDestroyBitstreamBuffer(encoder_, output_);
        if (registered_) d_.api.nvEncUnregisterResource(encoder_, registered_);
        if (input_) d_.free(input_);
        d_.api.nvEncDestroyEncoder(encoder_);
    }
    int capability(NV_ENC_CAPS field) {
        NV_ENC_CAPS_PARAM caps{};
        caps.version = NV_ENC_CAPS_PARAM_VER;
        caps.capsToQuery = field;
        int value = 0;
        ensure(d_.api.nvEncGetEncodeCaps(encoder_, NV_ENC_CODEC_HEVC_GUID, &caps, &value), "HEVC cap query");
        return value;
    }
    void initialize(unsigned refs = 0, bool allowReferenceHistory = false) {
        NV_ENC_PRESET_CONFIG preset{};
        preset.version = NV_ENC_PRESET_CONFIG_VER;
        preset.presetCfg.version = NV_ENC_CONFIG_VER;
        ensure(d_.api.nvEncGetEncodePresetConfigEx(encoder_, NV_ENC_CODEC_HEVC_GUID, NV_ENC_PRESET_P4_GUID,
               NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY, &preset), "NVENC preset");
        cfg_ = preset.presetCfg;
        cfg_.profileGUID = NV_ENC_HEVC_PROFILE_MAIN_GUID;
        cfg_.gopLength = 30;
        cfg_.frameIntervalP = 1;
        auto& rc = cfg_.rcParams;
        rc.rateControlMode = NV_ENC_PARAMS_RC_CBR;
        rc.averageBitRate = rc.maxBitRate = High;
        rc.vbvBufferSize = rc.vbvInitialDelay = High / Fps;
        rc.zeroReorderDelay = 1;
        rc.enableLookahead = 0;
        rc.lookaheadDepth = 0;
        rc.multiPass = NV_ENC_MULTI_PASS_DISABLED;
        auto& hevc = cfg_.encodeCodecConfig.hevcConfig;
        hevc.idrPeriod = cfg_.gopLength;
        if (refs) {
            hevc.maxNumRefFramesInDPB = allowReferenceHistory ? refs : 1;
            // Restrict actual P prediction to one reference; keep other pictures as history.
            if (allowReferenceHistory) hevc.numRefL0 = NV_ENC_NUM_REF_FRAMES_1;
        }
        hevc.outputAUD = hevc.repeatSPSPPS = 1;
        hevc.enableFillerDataInsertion = hevc.enableIntraRefresh = 0;

        init_.version = NV_ENC_INITIALIZE_PARAMS_VER;
        init_.encodeGUID = NV_ENC_CODEC_HEVC_GUID;
        init_.presetGUID = NV_ENC_PRESET_P4_GUID;
        init_.tuningInfo = NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
        init_.encodeWidth = init_.darWidth = init_.maxEncodeWidth = Width;
        init_.encodeHeight = init_.darHeight = init_.maxEncodeHeight = Height;
        init_.frameRateNum = Fps;
        init_.frameRateDen = 1;
        init_.enablePTD = 1;
        init_.encodeConfig = &cfg_;
        ensure(d_.api.nvEncInitializeEncoder(encoder_, &init_), "NVENC initialize");

        // Width is 256-byte aligned. UV follows the luma plane at the same pitch.
        ensure(d_.alloc(&input_, Bytes), "CUDA input allocation");
        NV_ENC_REGISTER_RESOURCE reg{};
        reg.version = NV_ENC_REGISTER_RESOURCE_VER;
        reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR;
        reg.resourceToRegister = reinterpret_cast<void*>(input_);
        reg.width = Width;
        reg.height = Height;
        reg.pitch = Width;
        reg.bufferFormat = NV_ENC_BUFFER_FORMAT_NV12;
        reg.bufferUsage = NV_ENC_INPUT_IMAGE;
        ensure(d_.api.nvEncRegisterResource(encoder_, &reg), "NVENC register input");
        registered_ = reg.registeredResource;
        NV_ENC_CREATE_BITSTREAM_BUFFER buffer{};
        buffer.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
        ensure(d_.api.nvEncCreateBitstreamBuffer(encoder_, &buffer), "NVENC create output");
        output_ = buffer.bitstreamBuffer;
    }
    long long reconfigure(bool reset) {
        NV_ENC_RECONFIGURE_PARAMS params{};
        params.version = NV_ENC_RECONFIGURE_PARAMS_VER;
        auto next = cfg_;
        next.rcParams.averageBitRate = next.rcParams.maxBitRate = Low;
        params.reInitEncodeParams = init_;
        params.reInitEncodeParams.encodeConfig = &next;
        params.resetEncoder = params.forceIDR = reset;
        const auto before = Clock::now();
        ensure(d_.api.nvEncReconfigureEncoder(encoder_, &params), "NVENC reconfigure");
        return std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - before).count();
    }
    bool supports_invalidation() {
        return d_.api.nvEncInvalidateRefFrames && capability(NV_ENC_CAPS_SUPPORT_REF_PIC_INVALIDATION);
    }
    int invalidate(uint64_t output_timestamp) {
        return d_.api.nvEncInvalidateRefFrames(encoder_, output_timestamp);
    }
    void encode(const std::vector<char>& frame, uint32_t i, uint32_t target, long long switchUs,
                std::ofstream& bitstream, std::ofstream& trace,
                const recovery::Decision* recovery = nullptr) {
        ensure(d_.upload(input_, frame.data(), Bytes), "CUDA upload");
        NV_ENC_MAP_INPUT_RESOURCE map{};
        map.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
        map.registeredResource = registered_;
        ensure(d_.api.nvEncMapInputResource(encoder_, &map), "NVENC map input");
        NV_ENC_PIC_PARAMS pic{};
        pic.version = NV_ENC_PIC_PARAMS_VER;
        pic.inputBuffer = map.mappedResource;
        pic.bufferFmt = map.mappedBufferFmt;
        pic.inputWidth = Width;
        pic.inputHeight = Height;
        pic.inputPitch = Width;
        pic.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
        pic.frameIdx = i;
        pic.inputTimeStamp = recovery::timestamp(i);
        if (recovery && recovery::forces_idr(recovery->action))
            pic.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
        pic.outputBitstream = output_;

        NV_ENC_LOCK_BITSTREAM locked{};
        locked.version = NV_ENC_LOCK_BITSTREAM_VER;
        locked.outputBitstream = output_;
        const auto before = Clock::now();
        try {
            // NEED_MORE_INPUT is a failure for this single-buffer zero-reorder probe.
            ensure(d_.api.nvEncEncodePicture(encoder_, &pic), "NVENC encode");
            ensure(d_.api.nvEncLockBitstream(encoder_, &locked), "NVENC lock");
        } catch (...) {
            d_.api.nvEncUnmapInputResource(encoder_, map.mappedResource);
            throw;
        }
        const auto encodeUs = std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - before).count();
        // Stream errors are checked after unlocking and unmapping.
        bitstream.write(static_cast<const char*>(locked.bitstreamBufferPtr), locked.bitstreamSizeInBytes);
        const auto unlock = d_.api.nvEncUnlockBitstream(encoder_, output_);
        const auto unmap = d_.api.nvEncUnmapInputResource(encoder_, map.mappedResource);
        ensure(unlock, "NVENC unlock");
        ensure(unmap, "NVENC unmap");
        if (locked.outputTimeStamp != pic.inputTimeStamp || !locked.bitstreamSizeInBytes)
            throw std::runtime_error("Expected exactly one in-order nonempty AU for every frame");
        trace << i << ',' << pic.inputTimeStamp << ',' << target << ',' << locked.bitstreamSizeInBytes
              << ',' << encodeUs << ',' << switchUs;
        if (recovery)
            trace << ',' << recovery::label(recovery->action) << ',' << recovery->attempts
                  << ',' << recovery->api_status << ',' << unsigned(locked.pictureType);
        trace << '\n';
        if (!trace || !bitstream) throw std::runtime_error("Cannot write trace/bitstream");
    }
    void end() {
        NV_ENC_PIC_PARAMS eos{};
        eos.version = NV_ENC_PIC_PARAMS_VER;
        eos.encodePicFlags = NV_ENC_PIC_FLAG_EOS;
        ensure(d_.api.nvEncEncodePicture(encoder_, &eos), "NVENC end");
    }
};

void run(Driver& driver, const fs::path& input, const fs::path& out, const std::string& arm) {
    std::ifstream source(input, std::ios::binary);
    std::ofstream bitstream(out / (arm + ".hevc"), std::ios::binary);
    std::ofstream trace(out / (arm + ".csv"));
    if (!source || !bitstream || !trace) throw std::runtime_error("Cannot open benchmark files");
    trace << "frame,pts_us,target_bps,au_bytes,encode_us,switch_us\n";
    Session session(driver);
    session.initialize();
    std::vector<char> frame(Bytes);
    const bool changes = arm != "steady";
    for (uint32_t i = 0; i < Count; ++i) {
        if (!source.read(frame.data(), frame.size())) throw std::runtime_error("Truncated NV12 fixture");
        const auto switchUs = changes && i == Step ? session.reconfigure(arm == "forced") : -1;
        session.encode(frame, i, changes && i >= Step ? Low : High, switchUs, bitstream, trace);
    }
    session.end();
    bitstream.close();
    trace.close();
    if (!trace || !bitstream) throw std::runtime_error("Cannot finish writing trace/bitstream");
}

void run_recovery(Driver& driver, const fs::path& input, const fs::path& out, unsigned refs,
                  const recovery::Trial& trial, bool experimental) {
    const auto arm = std::string(trial.name) + (experimental ? "-rfi" : "-idr");
    std::ifstream source(input, std::ios::binary);
    std::ofstream bitstream(out / (arm + ".hevc"), std::ios::binary);
    std::ofstream trace(out / (arm + ".csv"));
    if (!source || !bitstream || !trace) throw std::runtime_error("Cannot open recovery files");
    Session session(driver);
    const bool multipleRefs = session.capability(NV_ENC_CAPS_SUPPORT_MULTIPLE_REF_FRAMES) != 0;
    const bool supports = experimental && multipleRefs && session.supports_invalidation();
    session.initialize(refs, multipleRefs);
    std::cout << arm << " requested_dpb_refs=" << refs
              << " configured_dpb_refs=" << (multipleRefs ? refs : 1);
    if (experimental) std::cout << " rfi_supported=" << supports;
    std::cout << '\n';
    trace << "frame,pts_us,target_bps,au_bytes,encode_us,switch_us,action,attempts,api_status,picture_type\n";
    std::vector<char> frame(Bytes);
    for (uint32_t i = 0; i < Count; ++i) {
        if (!source.read(frame.data(), frame.size())) throw std::runtime_error("Truncated NV12 fixture");
        recovery::Decision decision{recovery::Action::none};
        if (i == trial.first.feedback || (trial.second.feedback && i == trial.second.feedback)) {
            const auto event = i == trial.first.feedback ? trial.first : trial.second;
            decision = recovery::choose(experimental, supports, refs, trial.first.first_missing, event,
                                        [&](uint64_t pts) { return session.invalidate(pts); });
        }
        session.encode(frame, i, High, -1, bitstream, trace, &decision);
    }
    session.end();
    bitstream.close();
    trace.close();
    if (!trace || !bitstream) throw std::runtime_error("Cannot finish writing recovery trace/bitstream");
}

// Integer-only fixture: stable across compilers and OSes; never captures a screen.
void make_fixture(const fs::path& path) {
    if (fs::exists(path)) throw std::runtime_error("Fixture output already exists");
    std::ofstream output(path, std::ios::binary);
    if (!output) throw std::runtime_error("Cannot create NV12 fixture");
    std::vector<uint8_t> pixels(Bytes);
    for (uint32_t n = 0; n < Count; ++n) {
        uint32_t noise = 0x8df93127u ^ (n * 0x9e3779b9u);
        for (uint32_t y = 0; y < Height; ++y) {
            for (uint32_t x = 0; x < Width; ++x) {
                // Text-like bars, high-detail panning tiles, and moving texture.
                const auto sx = x + 13 * n, sy = y + 5 * n;
                uint32_t value = 24 + ((sx ^ sy) & 31) + 120 * (((sx / 28) ^ (sy / 21)) & 1);
                if (y < 170) value = 38 + 145 * (((x / 5) ^ (y / 7)) & 1) * (x / 55 % 3 != 2);
                if (x >= 440 && x < 1840 && y >= 300 && y < 1120) {
                    noise ^= noise << 13;
                    noise ^= noise >> 17;
                    noise ^= noise << 5;
                    value = (value * 3 + (noise & 255)) / 4;
                }
                pixels[y * Width + x] = static_cast<uint8_t>(value);
            }
        }
        for (uint32_t y = 0; y < Height / 2; ++y) {
            for (uint32_t x = 0; x < Width; x += 2) {
                const size_t k = Width * Height + y * Width + x;
                pixels[k] = static_cast<uint8_t>(96 + ((x / 12 + n * 3) & 63));
                pixels[k + 1] = static_cast<uint8_t>(96 + ((y / 6 + n * 5) & 63));
            }
        }
        output.write(reinterpret_cast<const char*>(pixels.data()), pixels.size());
        if (!output) throw std::runtime_error("Cannot write NV12 fixture");
    }
    output.close();
    if (!output) throw std::runtime_error("Cannot finish NV12 fixture");
}

void verify_hardware(Driver& driver) {
    Session probe(driver);
    if (!probe.capability(NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE))
        throw std::runtime_error("GPU does not advertise HEVC dynamic bitrate changes");
    // Capability query only; no layered bitstream is produced.
    std::cout << "hevc_temporal_svc=" << probe.capability(NV_ENC_CAPS_SUPPORT_TEMPORAL_SVC)
              << " max_temporal_layers=" << probe.capability(NV_ENC_CAPS_NUM_MAX_TEMPORAL_LAYERS) << '\n';
}

template <typename Char> int probe_main(int argc, Char** argv) try {
    if (argc == 3 && fs::path(argv[1]) == "--make-fixture") {
        make_fixture(argv[2]);
        return 0;
    }
    if (argc == 2 && fs::path(argv[1]) == "--check-driver") {
        Driver driver(0);
        verify_hardware(driver);
        return 0;
    }
    if ((argc == 5 || argc == 6) && fs::path(argv[1]) == "--recovery") {
        const auto depthText = fs::path(argv[4]).string();
        if (depthText != "5" && depthText != "6" && depthText != "8")
            throw std::runtime_error("Recovery reference depth must be 5, 6 or 8");
        const unsigned refs = static_cast<unsigned>(std::stoi(depthText));
        if (fs::file_size(argv[2]) != Count * Bytes)
            throw std::runtime_error("Input must contain exactly 240 raw 2560x1440 NV12 frames");
        Driver driver(argc == 6 ? std::stoi(fs::path(argv[5]).string()) : 0);
        if (!fs::create_directory(argv[3])) throw std::runtime_error("Output directory already exists");
        {
            std::ofstream metadata(fs::path(argv[3]) / "requested-dpb-refs.txt");
            metadata << refs << '\n';
            metadata.close();
            if (!metadata) throw std::runtime_error("Cannot write recovery reference config");
        }
        for (const auto& trial : recovery::Trials)
            for (bool experimental : {false, true}) run_recovery(driver, argv[2], argv[3], refs, trial, experimental);
        return 0;
    }
    if (argc != 3 && argc != 4) {
        std::cerr << "usage: probe input-1440p60-240frames.nv12 new-output-directory [cuda-device-ordinal]\n"
                     "       probe --make-fixture output.nv12 | --check-driver\n"
                     "       probe --recovery input.nv12 new-output-directory {5|6|8} [cuda-device-ordinal]\n";
        return 2;
    }
    if (fs::file_size(argv[1]) != Count * Bytes)
        throw std::runtime_error("Input must contain exactly 240 raw 2560x1440 NV12 frames");
    Driver driver(argc == 4 ? std::stoi(fs::path(argv[3]).string()) : 0);
    verify_hardware(driver);
    if (!fs::create_directory(argv[2])) throw std::runtime_error("Output directory already exists");
    for (const auto* arm : {"steady", "rate-only", "forced"})
        run(driver, argv[1], argv[2], arm);
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}

#ifdef _WIN32
int wmain(int argc, wchar_t** argv) { return probe_main(argc, argv); }
#else
int main(int argc, char** argv) { return probe_main(argc, argv); }
#endif
