# Share the app's saved schema with dax-interact

An app can have Read and Build access without a model definition. Use the
[dax-interact import format](https://github.com/savoy9/dax-interact/blob/bf51c4589d046e4b22a952eab0ec92b4cee17ef8/docs/reference.md#import-a-model-schema)
so one reviewed file serves both query checking and interaction rewriting,
instead of inventing a second format or exporting partial TMDL. A saved
schema is evidence of visible names, not proof of absence: keep the
reader's warnings and never use it to check the model's own DAX.
