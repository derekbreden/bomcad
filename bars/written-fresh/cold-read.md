# Cold read

Give a reader this page and the source tree. Nothing else: no commit log, no plan, no chat, no
summary from whoever wrote the code, and not the other pages in this folder. The reader answers
from the source alone and gives a file and line for every answer.

Use at least three readers who do not see each other's answers.

## The server

1. A request arrives. Where is the caller's identity established? List every place.
2. Where do you look to see every route the server answers?
3. Which routes answer without a sign-in, and where is that decided?
4. Who may post a journal entry, and where is that written?
5. A journal entry is posted. Which file on disk holds it afterwards? Is there any other store it
   could have landed in?
6. You want to add a route. List every place you would touch.
7. Is the API contract document correct? How can you tell without reading every handler?
8. Pick five handlers at random. For each, say in one sentence what it does, and where the
   business rule it applies is written.
9. From file names alone, say what each file in the server is for. List any name that tells you
   when or why a file was written and not what it is.
10. What version is the product?

## Anywhere

11. List every pair of things that do the same job: two functions, types, routes, stores, files or
    documents.
12. List what you would delete: anything unused, duplicated, or kept for a caller that no longer
    exists.
13. Quote any comment that told you about the code's past and not the code.
14. What confused you, and how long did each answer take?

## Passing

- Questions 1 to 7 and 10 each have one answer, in one place, and every reader gives the same one.
- Question 8: every reader manages all five without scrolling past one screen per handler.
- Questions 9, 11, 12 and 13 come back empty from every reader.

Whoever runs the read reports each reader's answers as given. A list that differs between readers
is a failure of the code, not of the reader.
