// AAudio 输出桥（§3.12 `:core-audio`）。
//
// JNI 方法挂在 `dev.beam.core.audio.AAudioNativeOutput` 上：
//   nativeOpen(sampleRate, channels) -> handle
//   nativeWrite(handle, pcm, offset, length) -> 写入字节数
//   nativeClose(handle)
//
// 独占共享模式失败时回退到共享模式。打开失败返回 0，不抛 Java 异常。

#include <aaudio/AAudio.h>
#include <android/log.h>
#include <jni.h>

#include <cstdint>
#include <vector>

namespace {

constexpr const char* kTag = "beam_aaudio";

struct StreamHandle {
    AAudioStream* stream;
    int32_t channels;
};

void log_failure(const char* step, aaudio_result_t result) {
    __android_log_print(ANDROID_LOG_WARN, kTag, "%s failed: %s", step, AAudio_convertResultToText(result));
}

StreamHandle* as_handle(jlong raw) {
    return reinterpret_cast<StreamHandle*>(static_cast<uintptr_t>(raw));
}

aaudio_result_t open_stream(AAudioStreamBuilder* builder, aaudio_sharing_mode_t mode, AAudioStream** out) {
    AAudioStreamBuilder_setSharingMode(builder, mode);
    return AAudioStreamBuilder_openStream(builder, out);
}

}  // namespace

extern "C" JNIEXPORT jlong JNICALL
Java_dev_beam_core_audio_AAudioNativeOutput_nativeOpen(JNIEnv* /*env*/, jobject /*thiz*/, jint sample_rate,
                                                        jint channels) {
    if (sample_rate <= 0 || channels <= 0) {
        return 0;
    }

    AAudioStreamBuilder* builder = nullptr;
    aaudio_result_t result = AAudio_createStreamBuilder(&builder);
    if (result != AAUDIO_OK || builder == nullptr) {
        log_failure("AAudio_createStreamBuilder", result);
        return 0;
    }

    AAudioStreamBuilder_setDirection(builder, AAUDIO_DIRECTION_OUTPUT);
    AAudioStreamBuilder_setFormat(builder, AAUDIO_FORMAT_PCM_I16);
    AAudioStreamBuilder_setPerformanceMode(builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    AAudioStreamBuilder_setUsage(builder, AAUDIO_USAGE_GAME);
    AAudioStreamBuilder_setSampleRate(builder, sample_rate);
    AAudioStreamBuilder_setChannelCount(builder, channels);

    AAudioStream* stream = nullptr;
    result = open_stream(builder, AAUDIO_SHARING_MODE_EXCLUSIVE, &stream);
    if (result != AAUDIO_OK || stream == nullptr) {
        log_failure("exclusive open", result);
        if (stream != nullptr) {
            AAudioStream_close(stream);
            stream = nullptr;
        }
        result = open_stream(builder, AAUDIO_SHARING_MODE_SHARED, &stream);
    }
    AAudioStreamBuilder_delete(builder);

    if (result != AAUDIO_OK || stream == nullptr) {
        log_failure("shared open", result);
        if (stream != nullptr) {
            AAudioStream_close(stream);
        }
        return 0;
    }

    result = AAudioStream_requestStart(stream);
    if (result != AAUDIO_OK) {
        log_failure("requestStart", result);
        AAudioStream_close(stream);
        return 0;
    }

    auto* handle = new StreamHandle{stream, channels};
    return static_cast<jlong>(reinterpret_cast<uintptr_t>(handle));
}

extern "C" JNIEXPORT jint JNICALL
Java_dev_beam_core_audio_AAudioNativeOutput_nativeWrite(JNIEnv* env, jobject /*thiz*/, jlong raw, jbyteArray pcm,
                                                         jint offset, jint length) {
    StreamHandle* handle = as_handle(raw);
    if (handle == nullptr || handle->stream == nullptr || pcm == nullptr || length <= 0 || offset < 0) {
        return 0;
    }
    const jsize pcm_len = env->GetArrayLength(pcm);
    if (offset > pcm_len || length > pcm_len - offset) {
        return 0;
    }

    const int32_t channels = handle->channels > 0 ? handle->channels : 1;
    const int32_t bytes_per_frame = channels * static_cast<int32_t>(sizeof(int16_t));
    if (bytes_per_frame <= 0 || length < bytes_per_frame) {
        return 0;
    }
    const int32_t frames = length / bytes_per_frame;
    const int32_t bytes = frames * bytes_per_frame;

    std::vector<jbyte> buffer(static_cast<size_t>(bytes));
    env->GetByteArrayRegion(pcm, offset, bytes, buffer.data());
    if (env->ExceptionCheck()) {
        return 0;
    }

    // 100 ms：缓冲满时给一点背压，避免无限阻塞音频线程。
    constexpr int64_t kTimeoutNs = 100'000'000LL;
    const aaudio_result_t written =
        AAudioStream_write(handle->stream, buffer.data(), frames, kTimeoutNs);
    if (written < 0) {
        log_failure("write", written);
        return 0;
    }
    return static_cast<jint>(written) * bytes_per_frame;
}

extern "C" JNIEXPORT void JNICALL
Java_dev_beam_core_audio_AAudioNativeOutput_nativeClose(JNIEnv* /*env*/, jobject /*thiz*/, jlong raw) {
    StreamHandle* handle = as_handle(raw);
    if (handle == nullptr) {
        return;
    }
    if (handle->stream != nullptr) {
        AAudioStream_requestStop(handle->stream);
        AAudioStream_close(handle->stream);
        handle->stream = nullptr;
    }
    delete handle;
}
