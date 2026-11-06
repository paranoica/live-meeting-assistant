# Speech recognition bench texts

Reference texts for measuring LMA's speech recognition: Russian with English IT terms, English
with IT and medical terms, Russian medical. Read each aloud at a normal pace, as in a call,
into the microphone LMA uses; the recordings stay outside the repository (they are a voice).

    mkdir -p ~/lma-bench
    pw-record --rate 16000 --channels 1 ~/lma-bench/ru_it.wav    # read ru_it.txt, then Ctrl+C

Same for `en_it`, `en_med`, `ru_med`. Words are compared after lower-casing and dropping
punctuation, with ё read as е.
