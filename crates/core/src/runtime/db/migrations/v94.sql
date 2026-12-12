-- An empty parameter value is no value, so a stored empty value is removed.
-- Secret values are encrypted here, and an empty one is read as no value.
DELETE FROM params WHERE value = '';
