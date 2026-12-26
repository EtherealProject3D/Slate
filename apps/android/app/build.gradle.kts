plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}
android {
    namespace = "com.etherealproject3d.slate"
    compileSdk = 36
    defaultConfig {
        // Preserve the installed app identity, private storage, and Android Keystore access.
        applicationId = "com.etherealproject3d.valt"
        minSdk = 26
        targetSdk = 36
        versionCode = 25
        versionName = "0.8.2"
        manifestPlaceholders["slateAppLabel"] = "Slate"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
    buildTypes {
        create("preview") {
            initWith(getByName("debug"))
            isDebuggable = false
            matchingFallbacks += listOf("debug")
            applicationIdSuffix = ".tablet"
            manifestPlaceholders["slateAppLabel"] = "Slate"
        }
    }
    buildFeatures { compose = true; buildConfig = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
}
val nativeOutput = rootProject.layout.projectDirectory.dir("../../target/slate-android-jni")
android.sourceSets["main"].jniLibs.srcDir(nativeOutput)
tasks.named("preBuild") {
    doFirst {
        for (abi in listOf("arm64-v8a", "x86_64")) {
            check(nativeOutput.file("$abi/libslate_bridge.so").asFile.exists()) {
                "Build the Rust Android libraries first; see apps/android/README.md"
            }
        }
    }
}
dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.10.01"))
    implementation("androidx.activity:activity-compose:1.11.0")
    implementation("com.google.android.gms:play-services-auth:21.5.1")
    implementation("com.google.android.gms:play-services-code-scanner:16.1.0")
    implementation("com.google.zxing:core:3.5.3")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
    androidTestImplementation("androidx.test:runner:1.7.0")
}
