plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    compileSdk = 37
    namespace = "org.talktype.ime"
    defaultConfig {
        minSdk = 24
        consumerProguardFiles("consumer-rules.pro")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    testOptions { unitTests.isReturnDefaultValues = true }
    sourceSets["main"].jniLibs.srcDir("src/main/jniLibs") // sherpa-onnx 2.0.4, fetched by app/tools/fetch-sherpa-android.sh
}

kotlin {
    compilerOptions { jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17 }
}

// The Rust engine (core/talktype-ffi): libtalktype_ffi.so for both ABIs plus its UniFFI Kotlin bindings, built by
// app/tools/build-engine-android.sh (cargo-ndk; incremental, so a no-op when nothing changed).
val buildEngine = tasks.register<Exec>("buildEngine") {
    commandLine("bash", "$rootDir/../../../tools/build-engine-android.sh")
}
tasks.named("preBuild") { dependsOn(buildEngine) }

dependencies {
    implementation("net.java.dev.jna:jna:5.17.0@aar") // UniFFI's Kotlin bindings load the library through JNA
    testImplementation("junit:junit:4.13.2")
}
