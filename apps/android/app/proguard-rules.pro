# Called from Rust through JNI by name: keep them as they are.
-keep class app.beam.android.BeamCore { *; }
-keep interface app.beam.android.BeamListener { *; }
-keep class * implements app.beam.android.BeamListener { *; }

# youtubedl-android uses reflection-free code but keep it whole to be safe.
-keep class com.yausername.** { *; }
-keep class org.apache.commons.compress.archivers.zip.** { *; }
