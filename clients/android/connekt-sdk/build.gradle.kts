plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
    id("maven-publish")
}

android {
    namespace = "com.connekt.sdk"
    compileSdk = 35

    defaultConfig {
        minSdk = 21
        consumerProguardFiles("consumer-rules.pro")
    }

    publishing {
        singleVariant("release") {
            withSourcesJar()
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
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.9.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.9.0")
}

afterEvaluate {
    val sdkGroup = providers.gradleProperty("CONNEKT_GROUP").orElse("com.connekt").get()
    val sdkVersion = providers.gradleProperty("CONNEKT_VERSION").orElse("0.1.0").get()
    val stagingDir = providers.gradleProperty("connektStagingDir").orNull

    publishing {
        publications {
            create<MavenPublication>("release") {
                groupId = sdkGroup
                artifactId = "connekt-sdk"
                version = sdkVersion
                from(components["release"])

                pom {
                    name.set("Connekt Android SDK")
                    description.set("Zero-config bidirectional communication SDK for Android over ADB USB and LAN WebSocket.")
                    url.set("https://github.com/connekt/connekt")
                    licenses {
                        license {
                            name.set("MIT License")
                            url.set("https://opensource.org/licenses/MIT")
                        }
                    }
                    developers {
                        developer {
                            id.set("connekt")
                            name.set("Connekt Contributors")
                        }
                    }
                    scm {
                        connection.set("scm:git:git://github.com/connekt/connekt.git")
                        developerConnection.set("scm:git:ssh://github.com/connekt/connekt.git")
                        url.set("https://github.com/connekt/connekt")
                    }
                }
            }
        }
        if (!stagingDir.isNullOrBlank()) {
            repositories {
                maven {
                    name = "localStaging"
                    url = uri(stagingDir)
                }
            }
        }
    }
}
