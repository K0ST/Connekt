plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val testLocalNetworkPermission = providers.gradleProperty("fileLabLocalNetworkPermission").orNull == "true"
if (testLocalNetworkPermission) layout.buildDirectory.set(file("build/local-network-test"))

android {
    namespace = "dev.mobra.connekt.filelab"
    compileSdk = 35
    defaultConfig {
        applicationId = if (testLocalNetworkPermission) "dev.mobra.connekt.filelab.lancheck" else "dev.mobra.connekt.filelab"
        minSdk = 21
        targetSdk = if (testLocalNetworkPermission) 37 else 35
        versionCode = 1
        versionName = "1"
    }
    if (testLocalNetworkPermission) {
        sourceSets["debug"].manifest.srcFile("src/localNetworkTest/AndroidManifest.xml")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

// Local device checks only. No release APK, launcher icon or test RPCs in the public demo.
androidComponents {
    beforeVariants(selector().withBuildType("release")) { it.enable = false }
}

dependencies {
    debugImplementation("dev.mobra:connekt-client:local")
    debugImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
}
