# Keep Connekt public API surface and auto-init ContentProvider.
-keep class com.connekt.sdk.* { public protected *; }
-keep class com.connekt.sdk.internal.ConnektInitProvider { *; }
