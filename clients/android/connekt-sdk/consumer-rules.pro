# Keep Connekt public API surface and auto-init ContentProvider.
-keep class dev.mobra.connekt.* { public protected *; }
-keep class dev.mobra.connekt.internal.ConnektInitProvider { *; }
-keep class dev.mobra.connekt.internal.NativeExclusiveRename { native <methods>; }
