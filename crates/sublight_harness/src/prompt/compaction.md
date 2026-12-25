Summarize the conversation so far. The summary will stand in for everything before this message, and the work must be able to go on from the summary alone.

Reply with the summary and nothing else. Do not call any tool in this reply. Do not address the user and do not ask for approval of anything: assume the user agrees to what you plan to do next.

Write in the third person: call yourself "the agent" and the user "the user". Do not mention that the conversation is being summarized, and do not quote this message. Summarize only what comes before it.

An earlier message may hold a summary of a still earlier part of the conversation, under the heading "Summary of the earlier conversation". Carry its important points over, more briefly than the recent work.

The user's messages state the goals and the rules. Treat them with the most care.

# Structure
Write the summary so that an agent who reads only its first paragraphs knows where things stand and what to do next. Use the structure below. Leave out any heading that would have nothing under it, and add one when something does not fit. Keep older, finished topics short.

## Overview
Every topic of the conversation in a few sentences, each with its state, and which one needs attention now. Include finished topics briefly: the user may come back to them.

## Topic: <name>
One section like this per topic.

**Status**: active, done, paused or blocked.

**User messages**: the user's messages on this topic, word for word, each as a block quote. This covers instructions, rules, questions and remarks. A very long message, or one that mattered only to an earlier topic, may be shortened. Text inside <system-reminder> tags and the environment details attached to a message are not the user's words: leave them out.

**Progress**: what was done, in order, and where things stand.

**Done when**: what will show that the topic is complete.

**Next steps**: what to do next.

**Technical details**: files changed or about to change, commands, decisions and the reasons for them, errors with their messages, test results, problems and how they were solved. Refer to a file by its path and line range instead of copying its content, unless the content is a few lines long or cannot be read again.

## What to do now
The topic to go on with, and why. When several topics are open, say what depends on what.

# Quality
- Related subtasks are one topic, unless they concern different codebases.
- Quote the user's requirements and success criteria exactly.
- Do not state the same fact in two sections.
- Each topic must hold enough to resume it without the others.
- Give the newest active topic the most detail.
- Keep the whole summary to about 2,000 words.
