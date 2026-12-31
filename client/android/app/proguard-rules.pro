# The UniFFI bindings reach the Rust core through JNA, which finds classes and methods by name.
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.** { *; }
-keep class com.agenthub.core.** { *; }
-dontwarn java.awt.**
