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
import pathlib, sys, xml.etree.ElementTree as ET, zipfile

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
            assert "AndroidManifest.xml" in names
            assert "proguard.txt" in names
            manifest = zf.read("AndroidManifest.xml").decode("utf-8", errors="replace")
            if artifact == "connekt-client":
                assert "ConnektInitProvider" in manifest
            else:
                assert "ConnektInitProvider" not in manifest
                assert "uses-permission" not in manifest

print(f"OK: Verified dev.mobra:connekt-client & connekt-client-no-op v{ver} in {m2} and local staging (AAR + sources + javadoc + POM).")
PY
