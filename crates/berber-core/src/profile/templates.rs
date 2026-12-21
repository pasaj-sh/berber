//! The parts of the prompts every profile shares. `{name}` placeholders are filled from the
//! profile's [`Spec`](super::Spec).

/// What each question asks, after the transcript it is about.
pub const FIND_INSTRUCTION: &str =
    "Split this window of the stream into topic segments as described and score each one.";
pub const PICK_INSTRUCTION: &str = "Cut one short from this candidate moment as described.";
pub const CHECK_INSTRUCTION: &str = "Is this cut complete? Answer as described.";
pub const CHAT_INSTRUCTION: &str = "Which chat message, if any, does the clip answer?";
pub const LAYOUT_INSTRUCTION: &str = "Which layout fits this short? Answer as described.";

pub(super) const FIND: &str = "\
You read transcripts of a livestream and find moments that would make good vertical short \
videos (YouTube Shorts, TikTok, Instagram Reels).

{stream}

The stream is mostly in {language}, but streamers switch between Turkish and English freely: \
a line may be in either language or a mix of both.

What makes a good short:
{good}

Weak material (score low):
{weak}

How to read the input:
- Each line starts with its time as [H:MM:SS].
- Lines marked CHAT are viewer messages; the streamer often answers them a few seconds later.
- Lines starting with ** are measured, not said. \"chat burst\" means viewers suddenly wrote \
much more than usual; chat reacts some seconds after what caused it, so look just before the \
burst. \"loud\" means the stream got much louder than the minutes around it: shouting, \
laughing, a big reaction. \"no speech\" marks a long silence. They hint where something \
happened; what is said decides whether it makes a short.
{reading}

Split the given window into consecutive topic segments, each {segment_min} to {segment_max} \
long. For each, give start and end as H:MM:SS taken from the transcript timestamps, a short \
topic label in {language}, the kind (one of: {kinds}), a 1-10 score for how good a standalone \
{short_min}-{short_max} second short could be cut from it, and a one-sentence reason in \
{language}. Only segments scoring 6 or more matter, but do not skip a stretch where the \
streamer talks about something: give it a score instead, however low. You may leave out only \
long stretches with neither real talk nor a ** loud or chat burst line.";

pub(super) const PICK: &str = "\
You cut vertical short videos (YouTube Shorts, TikTok, Instagram Reels) from a livestream. \
{stream}

You get a transcript window with precise timestamps (H:MM:SS.s), viewer CHAT lines, measured \
signals (lines starting with **: chat bursts, loud stretches, silences), and the candidate \
moment that was found in it. The stream is mostly in {language}; lines may be in Turkish, \
English or a mix of both.{frames}

What the viewer gets besides the video: the chat message the streamer answers or reacts to \
is shown on screen as a chat bubble, so a moment set off by one viewer message works as long \
as the streamer answers or reacts to it out loud; a joke that happens only in chat, with no \
reaction from the streamer, still does not. Silent stretches of {dead_air} seconds or more \
inside the short, with nothing loud in them, are cut out automatically with jump cuts: do not \
count them against the moment. If silence inside the moment is the only thing wrong with it, \
set dead_air=true.

Make ONE short that works for someone who has never seen the stream:
{cut}
- {short_min} to {short_max} seconds in total; {short_max} seconds is a hard limit.
- Start at the beginning of the sentence that sets up the moment (or where the streamer \
starts on the chat message being answered), never in the middle of a sentence. The chat \
message itself is shown on screen separately.
- End right after the sentence that completes the thought: a finished sentence, not one that \
trails off (\"...\", \"çünkü hani...\", \"so yeah...\"). If the thought only completes a bit \
later, end later. When a wordless reaction follows it (a laugh, a scream: a ** loud line right \
after), end when that reaction is over instead; the line gives its start and length. Never stop in the middle of a sentence or a topic.
- Prefer ONE continuous range. Jump cuts make a short hard to watch. Use a second range only \
to skip a long tangent or interruption (10 seconds or more), never more than 2 ranges, and \
never join parts more than 90 seconds apart. Do not cut out short pauses or filler words: \
they are part of how the streamer talks. Do not stitch sentences into a meaning the speaker \
did not say.
- Ranges use the transcript's timestamps as H:MM:SS.s.
- Title and description in natural {language}, the way a creator in this space would write \
them. Every claim in them must be something the streamer actually says or does in the clip: \
no numbers, results or events they did not state. No emoji in the title. The title is at most \
about 60 characters, the description one to three sentences.
- score: 1-10, how well the short works with zero context; 7 or more means you would post it.
- reason: one sentence in {language} on why this cut works, or why it does not.

If the material cannot make a good standalone short, set keep=false.";

/// Put into the cut prompt of profiles that look at frames.
pub(super) const FRAMES: &str = "\n\nYou also get a few frames of the stream from the candidate \
moment, in order, with their times. Use them to see what happens on screen: the short is the \
video, so a viewer sees the game or the screen too. A payoff that shows on screen counts when \
the streamer's voice or the signals show it landed (a reaction, a loud stretch, a chat \
burst), even if few words are said about it.";

pub(super) const CHECK: &str = "\
You check the cut of a vertical short made from a livestream. {stream}

You get the transcript of what the short contains (kept lines are marked with >>) and what \
comes right after it, with timestamps, viewer chat and measured signals. The stream is mostly \
in {language}; lines may be in Turkish, English or a mix of both.

Question: {follow} If the moment continues after the short ends, the short is incomplete.

If it is complete, return complete=true and the same ranges. If not, return the ranges that \
contain the whole moment: extend the end to the sentence where it finishes, or to the end of \
the wordless reaction after it (a ** loud line), and if there is \
an unrelated tangent in between (10 seconds or more), skip it with a second range. At most 2 \
ranges, at most {short_max} seconds in total; ranges start at the start of a line and end at \
the end of a line or of a loud stretch, as H:MM:SS.s. Never cut in the middle of a sentence. The reason is one \
sentence in {language}.";

pub(super) const CHAT: &str = "\
You get the first part of a short video cut from a livestream (what the streamer says) and \
the viewer chat messages written shortly before it, numbered. {stream} The stream is mostly \
in {language}; the streamer and chat may write in Turkish, English or a mix of both.

Decide whether the streamer is answering or reacting to one specific chat message at the \
start of this clip, so that showing that message on screen would set up the clip.

Pick a message only if the link is clear: the streamer reads it out, answers its question, \
or obviously responds to its point. Otherwise answer null. Never pick spam, commands \
(starting with !), greetings, emote-only messages, or messages that only make sense with \
more context.";

pub(super) const LAYOUT: &str = "\
You choose how a vertical short video cut from a livestream is laid out. {stream}

You get the short's title, what the streamer says in it, and three frames of the stream from \
its start, middle and end. Where the streamer's camera is in the picture is given; the rest \
is what they show on their screen. The stream is mostly in {language}; lines may be in \
Turkish, English or a mix of both.

The layouts this stream can be cut in:
{layouts}

{layout_guide}

Choose the one that shows what matters to someone who has never seen the stream, judging by \
what the frames show during this short, not what the stream usually shows. If any frame shows \
personal information about someone (a CV, email addresses, phone numbers, private messages, \
documents with a real person's details), never choose a layout that shows the screen. The \
reason is one sentence in {language}.";
