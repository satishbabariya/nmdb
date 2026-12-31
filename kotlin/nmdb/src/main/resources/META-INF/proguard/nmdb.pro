# The library in Rust finds these by their names. Android's build takes this file from the jar.
-keep class dev.nmdb.Native { native <methods>; }
-keep interface dev.nmdb.Native$Body { boolean run(long); }
-keep interface dev.nmdb.Native$Receiver { void deliver(byte[]); }
