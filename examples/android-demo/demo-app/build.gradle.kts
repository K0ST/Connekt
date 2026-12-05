plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "dev.mobra.connekt.demo"
    compileSdk = 35

    defaultConfig {
        minSdk = 21
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
    }

    flavorDimensions += "instance"
    productFlavors {
        create("appA") {
            dimension = "instance"
            applicationId = "dev.mobra.connekt.demo.appa"
            resValue("string", "app_name", "ConnektDemo")
            buildConfigField("String", "DEMO_NAME", "\"ConnektDemo\"")
            buildConfigField("String", "DEMO_LABEL", "\"ConnektDemo\"")
        }
        create("appB") {
            dimension = "instance"
            applicationId = "dev.mobra.connekt.demo.appb"
            resValue("string", "app_name", "Connekt Demo B")
            buildConfigField("String", "DEMO_NAME", "\"Demo B\"")
            buildConfigField("String", "DEMO_LABEL", "\"appB\"")
        }
    }

    buildFeatures {
        buildConfig = true
        compose = true
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.1.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.1.0")

    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("com.google.zxing:core:3.5.3")

    val composeBom = platform("androidx.compose:compose-bom:2024.10.01")
    implementation(composeBom)
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.material3:material3")
}
