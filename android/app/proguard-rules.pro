# Keep Rust JNI entrypoints and platform TLS verifier callbacks intact under R8.
-keep class com.vinaywinai.databeam.NativeBridge { *; }
-keep class org.rustls.platformverifier.** { *; }

# Strip verbose/debug Android logcat calls in minified release builds while keeping debug/tailcatTest logs.
-assumenosideeffects class android.util.Log {
    public static boolean isLoggable(java.lang.String, int);
    public static int v(...);
    public static int d(...);
}
