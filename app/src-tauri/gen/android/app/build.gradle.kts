import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

val phonetestKeystore = File(
    System.getenv("TALKTYPE_TEST_KEYSTORE")
        ?: "${System.getProperty("user.home")}/.talktype-env/keys/talktype-test.jks"
)
val phonetestPassword: String? = System.getenv("TALKTYPE_TEST_KEYSTORE_PASSWORD")
    ?: File(phonetestKeystore.parentFile, "README.txt").takeIf { it.isFile }
        ?.readLines()
        ?.firstNotNullOfOrNull { line ->
            line.takeIf { it.startsWith("Password:") }?.substringAfter("Password:")?.trim()
        }
val phonetestAssetsDir = file("build/generated/phonetestAssets")

android {
    compileSdk = 37
    namespace = "org.talktype.app"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "org.talktype.app"
        minSdk = 24
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    signingConfigs {
        if (phonetestKeystore.isFile && !phonetestPassword.isNullOrEmpty()) {
            create("phonetest") {
                storeFile = phonetestKeystore
                storePassword = phonetestPassword
                keyAlias = "talktype-test"
                keyPassword = phonetestPassword
            }
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
        create("phonetest") {
            initWith(getByName("release"))
            matchingFallbacks += listOf("release")
            applicationIdSuffix = ".phonetest"
            versionNameSuffix = "-phonetest"
            isShrinkResources = true
            signingConfig = signingConfigs.findByName("phonetest")
            packaging {
                // Compress native libraries in the one-file test APK to save space.
                jniLibs.useLegacyPackaging = true
            }
        }
    }
    sourceSets {
        getByName("phonetest") {
            assets.directories.add(phonetestAssetsDir.path)
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

val stagePhonetestModels = tasks.register<Exec>("stagePhonetestModels") {
    commandLine("python3", "$rootDir/../../../tools/stage-phonetest-models.py", phonetestAssetsDir.absolutePath)
}

tasks.configureEach {
    when (name) {
        "mergeArm64PhonetestAssets",
        "mergeX86_64PhonetestAssets",
        "mergeUniversalPhonetestAssets" -> dependsOn(stagePhonetestModels)
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation(project(":ime"))
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))
