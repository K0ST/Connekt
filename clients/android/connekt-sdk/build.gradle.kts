import com.vanniktech.maven.publish.AndroidSingleVariantLibrary

plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
    id("com.vanniktech.maven.publish")
}

android {
    namespace = "dev.mobra.connekt"
    compileSdk = 35

    defaultConfig {
        minSdk = 21
        consumerProguardFiles("consumer-rules.pro")
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }

    sourceSets["main"].java.srcDir(rootProject.file("file-api/src"))
    sourceSets["main"].java.srcDir(rootProject.file("connection-api/src"))
    sourceSets["test"].java.srcDir(rootProject.file("api-parity-contract/src"))
}

dependencies {
    api("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.9.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.9.0")
}

val sdkGroup = providers.gradleProperty("CONNEKT_GROUP").orElse("dev.mobra").get()
val sdkVersion = providers.gradleProperty("CONNEKT_VERSION").orElse("0.4.0").get()
val stagingDir = providers.gradleProperty("connektStagingDir").orNull
val hasSigningCredentials =
    providers.gradleProperty("signingInMemoryKey").isPresent ||
        providers.gradleProperty("signing.keyId").isPresent ||
        providers.environmentVariable("ORG_GRADLE_PROJECT_signingInMemoryKey").isPresent

mavenPublishing {
    configure(
        AndroidSingleVariantLibrary(
            variant = "release",
            sourcesJar = true,
            publishJavadocJar = true,
        )
    )
    publishToMavenCentral(automaticRelease = true)
    if (hasSigningCredentials) {
        signAllPublications()
    }

    coordinates(sdkGroup, "connekt-client", sdkVersion)

    pom {
        name.set("Connekt Android Client SDK")
        description.set("Zero-config bidirectional communication SDK for Android over ADB USB and LAN WebSocket.")
        inceptionYear.set("2026")
        url.set("https://github.com/K0ST/Connekt")
        licenses {
            license {
                name.set("MIT License")
                url.set("https://opensource.org/licenses/MIT")
                distribution.set("https://opensource.org/licenses/MIT")
            }
        }
        developers {
            developer {
                id.set("K0ST")
                name.set("K0ST")
                url.set("https://github.com/K0ST")
            }
        }
        scm {
            connection.set("scm:git:git://github.com/K0ST/Connekt.git")
            developerConnection.set("scm:git:ssh://github.com/K0ST/Connekt.git")
            url.set("https://github.com/K0ST/Connekt")
        }
    }
}

if (!stagingDir.isNullOrBlank()) {
    publishing {
        repositories {
            maven {
                name = "localStaging"
                url = uri(stagingDir)
            }
        }
    }
}
