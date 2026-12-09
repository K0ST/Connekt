#!/usr/bin/env bash
# Build and inspect both Android SDKs in the two local repositories.
set -euo pipefail
unset PYTHONOPTIMIZE  # The artifact checks use Python assertions.

if [[ $# -ne 3 || "$1" != /* || "$2" != /* || -z "$3" ]]; then
  echo "Usage: $0 /absolute/maven-local /absolute/staging VERSION" >&2
  exit 2
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MAVEN_REPO="$1"
STAGING_REPO="$2"
VERSION="$3"

"$ROOT_DIR/clients/android/gradlew" -p "$ROOT_DIR/clients/android" \
  "-Dmaven.repo.local=$MAVEN_REPO" \
  :connekt-sdk:publishToMavenLocal \
  :connekt-sdk-no-op:publishToMavenLocal \
  :connekt-sdk:publishMavenPublicationToLocalStagingRepository \
  :connekt-sdk-no-op:publishMavenPublicationToLocalStagingRepository \
  "-PCONNEKT_VERSION=$VERSION" \
  "-PconnektStagingDir=$STAGING_REPO" \
  --no-daemon

python3 - "$MAVEN_REPO" "$STAGING_REPO" "$VERSION" <<'PY'
import io, pathlib, sys, xml.etree.ElementTree as ET, zipfile

m2 = pathlib.Path(sys.argv[1])
staged = pathlib.Path(sys.argv[2])
ver = sys.argv[3]

for repo_name, repo in (("mavenLocal", m2), ("localStaging", staged)):
    for artifact in ("connekt-client", "connekt-client-no-op"):
        base = repo / "dev" / "mobra" / artifact / ver
        aar = base / f"{artifact}-{ver}.aar"
        src_jar = base / f"{artifact}-{ver}-sources.jar"
        doc_jar = base / f"{artifact}-{ver}-javadoc.jar"
        pom = base / f"{artifact}-{ver}.pom"
        for f in (aar, src_jar, doc_jar, pom):
            assert f.is_file() and f.stat().st_size > 0, f"Missing {f} in {repo_name}"

        tree = ET.parse(pom)
        root = tree.getroot()
        ns = {"m": "http://maven.apache.org/POM/4.0.0"}
        assert root.findtext("m:groupId", namespaces=ns) == "dev.mobra"
        assert root.findtext("m:artifactId", namespaces=ns) == artifact
        assert root.findtext("m:version", namespaces=ns) == ver
        assert root.findtext("m:licenses/m:license/m:name", namespaces=ns) == "MIT License"
        assert root.findtext("m:scm/m:url", namespaces=ns) == "https://github.com/K0ST/Connekt"
        deps = [d.findtext("m:artifactId", namespaces=ns) for d in root.findall("m:dependencies/m:dependency", namespaces=ns)]
        assert "demo-app" not in deps
        if artifact == "connekt-client-no-op":
            assert "kotlinx-coroutines-android" not in deps, f"no-op should not pull coroutines-android: {deps}"

        with zipfile.ZipFile(aar) as zf:
            names = set(zf.namelist())
            assert "classes.jar" in names
            with zipfile.ZipFile(io.BytesIO(zf.read("classes.jar"))) as jar:
                classes = set(jar.namelist())
                for name in ("IncomingFile", "FileResult", "FileProgress", "FileReceipt", "Transport", "LanConfig", "PairingMode", "PairingMethod", "PairingConfig", "ConnectionInfo", "UsbConfig", "UsbMode", "UsbAccessoryIdentity"):
                    assert f"dev/mobra/connekt/{name}.class" in classes, (artifact, name)
                assert not any("/filelab/" in item for item in classes)
                for name in ("FileTransfers", "FileReceiver"):
                    assert (f"dev/mobra/connekt/internal/{name}.class" in classes) == (artifact == "connekt-client")
            with zipfile.ZipFile(src_jar) as sources:
                for name in ("ConnektFiles.kt", "ConnectionPolicy.kt", "AndroidUsbConfig.kt"):
                    assert any(item.endswith("/" + name) for item in sources.namelist()), (artifact, name)
            assert "AndroidManifest.xml" in names
            assert "proguard.txt" in names
            manifest = zf.read("AndroidManifest.xml").decode("utf-8", errors="replace")
            assert ("UsbAccessoryActivity" in manifest) == (artifact == "connekt-client")
            assert ("res/xml/connekt_usb_accessory.xml" in names) == (artifact == "connekt-client")
            if artifact == "connekt-client":
                assert "ConnektInitProvider" in manifest
            else:
                assert "ConnektInitProvider" not in manifest
                assert "uses-permission" not in manifest

print(f"OK: Verified dev.mobra:connekt-client & connekt-client-no-op v{ver} in {m2} and local staging (AAR + sources + javadoc + POM).")
PY

# Exercise the public contract from a different Gradle build. Maven coordinates
# must resolve from staging, even if a release with the same version is online.
consumer="$(mktemp -d "${TMPDIR:-/tmp}/connekt-android-consumer.XXXXXX")"
trap 'rm -rf "$consumer"' EXIT
mkdir -p "$consumer/app/src/main" "$consumer/app/src/test/java"
# Android Studio may be the only place where the SDK path is configured.
# Keep all other developer settings out of the external project.
if [[ -f "$ROOT_DIR/clients/android/local.properties" ]]; then
  sed -n '/^[[:space:]]*sdk\.dir[[:space:]]*[:=]/p' \
    "$ROOT_DIR/clients/android/local.properties" > "$consumer/local.properties"
fi
cp "$ROOT_DIR/examples/android-demo/build.gradle.kts" "$consumer/build.gradle.kts"
cp "$ROOT_DIR/clients/android/api-parity-contract/src/dev/mobra/connekt/parity/PublicApiParityContractTest.kt" \
    "$consumer/app/src/test/java/"
echo 'android.useAndroidX=true' > "$consumer/gradle.properties"
echo '<manifest />' > "$consumer/app/src/main/AndroidManifest.xml"
cat > "$consumer/settings.gradle.kts" <<'EOF'
pluginManagement {
    repositories { google(); mavenCentral(); gradlePluginPortal() }
}
dependencyResolutionManagement {
    repositories {
        exclusiveContent {
            forRepository { maven { url = file(providers.gradleProperty("testRepo").get()).toURI() } }
            filter { includeGroup("dev.mobra") }
        }
        google()
        mavenCentral()
    }
}
rootProject.name = "consumer"
include(":app")
EOF
cat > "$consumer/app/build.gradle.kts" <<'EOF'
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}
android {
    namespace = "example.consumer"
    compileSdk = 35
    defaultConfig { minSdk = 21 }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
}
val sdkVersion = providers.gradleProperty("sdkVersion").get()
dependencies {
    debugImplementation("dev.mobra:connekt-client:$sdkVersion")
    releaseImplementation("dev.mobra:connekt-client-no-op:$sdkVersion")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
EOF
"$ROOT_DIR/clients/android/gradlew" -p "$consumer" --no-daemon \
  "-PtestRepo=$STAGING_REPO" "-PsdkVersion=$VERSION" \
  :app:testDebugUnitTest :app:testReleaseUnitTest
echo "OK: External Android app used only the staged SDKs for debug and release."
