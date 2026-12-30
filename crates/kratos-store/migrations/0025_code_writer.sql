-- Never edit this file: databases in the field have already run it.
CREATE TABLE code_writer (
  only_row INTEGER NOT NULL PRIMARY KEY CHECK (only_row = 1),
  writer TEXT NOT NULL CHECK (writer IN ('leadDecides', 'builders'))
);
