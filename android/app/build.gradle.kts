plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "io.github.callamgraham.imago"
    compileSdk { version = release(37) { minorApiLevel = 2 } }

    defaultConfig {
        applicationId = "io.github.callamgraham.imago"
        // Android 13, with its permissions for photos and videos apart.
        minSdk = 33
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        // JNA brings its library for more machines than the Rust core is built for.
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    buildFeatures { compose = true }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

// ../build-rust.sh puts the Rust core into src/main/jniLibs, and its Kotlin
// bindings into src/main/java/uniffi.
dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.material3)
    implementation(libs.compose.foundation)
    implementation(libs.activity.compose)
    implementation(libs.media3.exoplayer)
    implementation(libs.media3.ui)
    implementation(libs.work)
    implementation(libs.coil.compose)
    implementation(libs.coil.network)
    implementation("${libs.jna.get()}@aar")
}
