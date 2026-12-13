plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val abis = listOf("armeabi-v7a", "arm64-v8a") + if (project.hasProperty("withEmulatorAbi")) listOf("x86_64") else emptyList()

android {
    namespace = "app.beam.android"
    compileSdk = 36

    defaultConfig {
        applicationId = "app.beam.android"
        // Android 8.0: covers older itel, Tecno and Infinix phones still in use.
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            // 32-bit for Android Go phones (they often run a 32-bit system even on
            // 64-bit chips), 64-bit for everything else. CI adds x86_64 to run the
            // app in an emulator (`-PwithEmulatorAbi`).
            abiFilters += abis
        }
    }

    signingConfigs {
        // A fixed key for test builds, so each new APK installs over the last one and
        // keeps your pairing. Not for Google Play: release builds get their own private key.
        create("test") {
            storeFile = file("beam-test.keystore")
            storePassword = "beamtest"
            keyAlias = "beam-test"
            keyPassword = "beamtest"
        }
    }

    buildTypes {
        debug {
            signingConfig = signingConfigs.getByName("test")
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    // One APK per processor type keeps downloads small on phones with little storage.
    splits {
        abi {
            isEnable = true
            reset()
            include(*abis.toTypedArray())
            isUniversalApk = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    packaging {
        // youtubedl-android unpacks Python from its native libraries at runtime, so they
        // must stay as real files on the phone (see android:extractNativeLibs).
        jniLibs { useLegacyPackaging = true }
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.05.00")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.core:core-ktx:1.16.0")
    // Grab: yt-dlp with its own Python, embedded (https://github.com/yausername/youtubedl-android).
    implementation("io.github.junkfood02.youtubedl-android:library:0.18.1")
}
