import org.jetbrains.kotlin.gradle.dsl.JvmTarget
import java.util.Properties

plugins {
    alias(libs.plugins.android.library)
    alias(libs.plugins.kotlin.android)
}

/**
 * 是否把 AAudio 的 CMake 构建接进 Gradle。
 *
 * 默认关闭：本机没有 CMake 时 `./gradlew test` 不能因为找不到 cmake 失败。
 * 需要原生库时同时满足：
 * - `-PbeamBuildNativeAudio=true`
 * - SDK 的 `cmake/<version>/bin/cmake` 存在（含 `D:\AndroidSDK\cmake`）
 */
val beamBuildNativeAudio: Boolean =
    providers.gradleProperty("beamBuildNativeAudio").orNull == "true"

fun cmakeToolchainPresent(): Boolean {
    val roots = mutableListOf<File>()
    roots += File("D:/AndroidSDK/cmake")
    System.getenv("ANDROID_SDK_ROOT")?.takeIf { it.isNotBlank() }?.let { roots += File(it, "cmake") }
    System.getenv("ANDROID_HOME")?.takeIf { it.isNotBlank() }?.let { roots += File(it, "cmake") }
    val local = rootProject.file("local.properties")
    if (local.isFile) {
        val props = Properties()
        local.inputStream().use { props.load(it) }
        props.getProperty("sdk.dir")?.takeIf { it.isNotBlank() }?.let { roots += File(it, "cmake") }
    }
    return roots.any { root ->
        root.isDirectory && root.walkTopDown().maxDepth(3).any { file ->
            file.isFile && (file.name == "cmake.exe" || file.name == "cmake")
        }
    }
}

android {
    namespace = "dev.beam.core.audio"
    compileSdk = 36
    buildToolsVersion = "36.0.0"

    defaultConfig {
        minSdk = 26
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }

    if (beamBuildNativeAudio && cmakeToolchainPresent()) {
        externalNativeBuild {
            cmake {
                path = file("src/main/cpp/CMakeLists.txt")
            }
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

dependencies {
    // AudioPacket 的定义在 :core-net，对外暴露因此使用 api。
    api(project(":core-net"))

    implementation(libs.kotlinx.coroutines.core)
    implementation(libs.kotlinx.coroutines.android)

    testImplementation(libs.junit)
    testImplementation(libs.kotlinx.coroutines.test)
}
