# Called from Rust through JNI by name: keep them as they are.
-keep class app.beam.android.BeamCore { *; }
-keep interface app.beam.android.BeamListener { *; }
-keep class * implements app.beam.android.BeamListener { *; }
