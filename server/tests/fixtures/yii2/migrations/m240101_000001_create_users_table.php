<?php

use yii\db\Migration;

class m240101_000001_create_users_table extends Migration
{
    public function safeUp()
    {
        $this->createTable('{{%users}}', [
            'id' => $this->primaryKey(),
            'email' => $this->string(255)->notNull(),
            'bio' => $this->text(),
        ]);
    }
}
