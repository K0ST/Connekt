.PHONY: help check release-local server server-headless demo-android demo-ios ios-sim docs docs-build build-js brand e2e

help:
	@echo "Connekt Developer Shortcuts:"
	@echo "  make check            Run full cross-platform build & test suite (tools/check/check-all.sh)"
	@echo "  make release-local    Build, package, publish locally & verify all SDKs (tools/release/release-local.sh)"
	@echo "  make server           Build and run PC Hub Server with Web UI (http://127.0.0.1:9527)"
	@echo "  make server-headless  Build and run pure headless PC Hub Server (no Web Demo UI)"
	@echo "  make demo-android     Install Android demo apps (appA & appB) to connected device via ADB"
	@echo "  make demo-ios         Open ConnektDemo.xcodeproj in Xcode"
	@echo "  make ios-sim          Build ConnektDemo for iOS Simulator via CLI"
	@echo "  make docs             Run Connekt VitePress documentation site locally"
	@echo "  make docs-build       Build static Connekt documentation site"
	@echo "  make build-js         Compile @connekt/client dist/ and embedded browser bundle"
	@echo "  make brand            Regenerate brand SVG/PNG/Android/Web icons"
	@echo "  make e2e              Run live Android device E2E regression (tools/check/e2e-device.py)"

check:
	./tools/check/check-all.sh

release-local:
	./tools/release/release-local.sh

server:
	cargo run --manifest-path server/Cargo.toml -p connekt-hub

server-headless:
	cargo run --manifest-path server/Cargo.toml -p connekt-hub --no-default-features

build-js:
	node tools/release/build-js.mjs

brand:
	python3 tools/brand/build_brand.py --no-png

e2e:
	python3 tools/check/e2e-device.py

demo-android:
	./examples/android-demo/gradlew -p examples/android-demo :demo-app:installAppADebug :demo-app:installAppBDebug

demo-ios:
	open examples/ios-demo/ConnektDemo.xcodeproj

ios-sim:
	xcodebuild -project examples/ios-demo/ConnektDemo.xcodeproj -scheme ConnektDemo -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' -derivedDataPath /tmp/connekt-ios-dd build

docs:
	npm --prefix docs run dev

docs-build:
	npm --prefix docs run build
